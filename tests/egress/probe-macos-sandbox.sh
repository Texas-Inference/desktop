#!/usr/bin/env bash
# Runner probe for macOS (spec section 11.3 and delivery step 1).
#
# 1. sandbox-exec with a profile that denies outbound network must stop curl,
#    and the unified log must hold a Sandbox `network-outbound` deny for curl.
# 2. A temporary keychain must allow add, find, and delete of a generic
#    password, then be deleted.
#
# Prints PASS or FAIL and exits 0 or 1.
set -euo pipefail

if [ "$(uname -s)" != "Darwin" ]; then
  echo "FAIL: probe-macos-sandbox.sh runs only on macOS"
  exit 1
fi

WORK="$(mktemp -d)"
KEYCHAIN="$WORK/ti-probe.keychain-db"
cleanup() {
  security delete-keychain "$KEYCHAIN" 2>/dev/null || true
  rm -rf "$WORK"
}
trap cleanup EXIT

fail() {
  echo "FAIL: $*"
  exit 1
}

# Part 1: sandbox deny and log query.
PROFILE='(version 1)(allow default)(deny network-outbound (remote ip "*:*"))'
T0="$(date '+%Y-%m-%d %H:%M:%S')"
sleep 1
# The kernel drops repeat sandbox reports for the same process name for a
# while, so a second run within minutes on the same Mac would find no entry.
# A small program built under a name unique to this run always gets a fresh
# report. A copy of /usr/bin/curl does not work: macOS kills a re-signed copy
# of a platform binary on GitHub's runners.
PROBE_NAME="tip$(openssl rand -hex 4)"  # under 16 characters, the kernel's process name limit
cat >"$WORK/connect.c" <<'C'
#include <arpa/inet.h>
#include <netinet/in.h>
#include <stdio.h>
#include <sys/socket.h>
#include <unistd.h>
/* Connects to 1.1.1.1:443 and exits 0 on success, 1 on any failure. */
int main(void) {
  int fd = socket(AF_INET, SOCK_STREAM, 0);
  if (fd < 0) { perror("socket"); return 1; }
  struct sockaddr_in a = {0};
  a.sin_family = AF_INET;
  a.sin_port = htons(443);
  inet_pton(AF_INET, "1.1.1.1", &a.sin_addr);
  if (connect(fd, (struct sockaddr *)&a, sizeof a) != 0) { perror("connect"); return 1; }
  close(fd);
  return 0;
}
C
cc -O1 -o "$WORK/$PROBE_NAME" "$WORK/connect.c" || fail "could not build the probe program"
# Without the sandbox the program must reach the network, so a failure inside
# it is the sandbox and not a missing network.
"$WORK/$PROBE_NAME" || fail "no network outside the sandbox, the probe proves nothing"
if sandbox-exec -p "$PROFILE" "$WORK/$PROBE_NAME"; then
  fail "the probe program reached the network inside the sandbox"
fi
echo "probe: the connection failed inside the sandbox, as expected"

# The unified log can lag a few seconds behind.
found=0
for _ in $(seq 1 10); do
  sleep 2
  log show --style ndjson --start "$T0" --predicate 'sender == "Sandbox"' >"$WORK/sandbox.ndjson" || true
  if python3 - "$WORK/sandbox.ndjson" "$PROBE_NAME" <<'PY'
import json, sys
hits = 0
with open(sys.argv[1], encoding="utf-8", errors="replace") as fh:
    for line in fh:
        line = line.strip()
        if not line.startswith("{"):
            continue
        try:
            msg = json.loads(line).get("eventMessage", "")
        except ValueError:
            continue
        if "deny" in msg and "network-outbound" in msg and sys.argv[2] in msg:
            print(f"probe: log entry: {msg}")
            hits += 1
sys.exit(0 if hits else 1)
PY
  then
    found=1
    break
  fi
done
if [ "$found" -ne 1 ]; then
  # GitHub-hosted runners (ci.yml) require the log entry. On the founder's Mac
  # the kernel has dropped repeat reports even for a fresh name, so there the
  # blocked connection above is the proof and a missing entry is a warning.
  if [ "${TI_PROBE_REQUIRE_LOG:-1}" = 1 ]; then
    fail "no Sandbox network-outbound deny for $PROBE_NAME in the unified log"
  fi
  echo "WARN: no Sandbox log entry for $PROBE_NAME (the connection was still blocked)"
fi

# Part 2: temporary keychain round trip.
PASSWORD="$(openssl rand -hex 16)"
SECRET="$(openssl rand -hex 16)"
security create-keychain -p "$PASSWORD" "$KEYCHAIN"
security unlock-keychain -p "$PASSWORD" "$KEYCHAIN"
security add-generic-password -a ti-probe -s ai.texasinference.probe -w "$SECRET" "$KEYCHAIN"
got="$(security find-generic-password -a ti-probe -s ai.texasinference.probe -w "$KEYCHAIN")"
[ "$got" = "$SECRET" ] || fail "keychain returned a different secret"
security delete-generic-password -a ti-probe -s ai.texasinference.probe "$KEYCHAIN" >/dev/null
if security find-generic-password -a ti-probe -s ai.texasinference.probe "$KEYCHAIN" >/dev/null 2>&1; then
  fail "keychain item still present after delete"
fi
security delete-keychain "$KEYCHAIN"
[ ! -e "$KEYCHAIN" ] || fail "temporary keychain still present after delete"
echo "probe: temporary keychain add, find, delete, and keychain delete worked"

echo "PASS: probe-macos-sandbox"
