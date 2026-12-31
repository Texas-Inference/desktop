#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

cargo build -p ti-daemon >/dev/null
BIN="$ROOT_DIR/target/debug/ti-daemon"

TMP_DIR="$(mktemp -d)"
DATA_DIR="$TMP_DIR/data"
CODE_FILE="$TMP_DIR/code.txt"
PORT=47899
DAEMON_PID=""

cleanup() {
  if [[ -n "$DAEMON_PID" ]] && kill -0 "$DAEMON_PID" 2>/dev/null; then
    kill -TERM "$DAEMON_PID" 2>/dev/null || true
    wait "$DAEMON_PID" 2>/dev/null || true
  fi
  rm -rf "$TMP_DIR"
}
trap cleanup EXIT

# 0. Non-loopback bind (0.0.0.0) MUST be refused with non-zero exit
if "$BIN" run --data-dir "$DATA_DIR" --tcp "0.0.0.0:${PORT}" >/dev/null 2>&1; then
  echo "FAIL: 0.0.0.0 bind should have been refused"
  exit 1
fi

"$BIN" run --data-dir "$DATA_DIR" --tcp "127.0.0.1:${PORT}" --pairing-code-out "$CODE_FILE" >"$TMP_DIR/daemon.log" 2>&1 &
DAEMON_PID=$!

# Wait for daemon to bind
for _ in $(seq 1 40); do
  if [[ -f "$CODE_FILE" ]] && curl -s -o /dev/null "http://127.0.0.1:${PORT}/rpc"; then
    break
  fi
  sleep 0.1
done

URL="http://127.0.0.1:${PORT}"

# 1. Unauthenticated /rpc -> 401
STATUS=$(curl -s -o /dev/null -w "%{http_code}" -X POST "$URL/rpc" \
  -H "Host: 127.0.0.1:${PORT}" \
  -H "Content-Type: application/json" \
  -d '{"method":"daemon_status"}')
[[ "$STATUS" == "401" ]] || { echo "FAIL: expected 401, got $STATUS"; exit 1; }

# 2. Origin header -> 403 and zero CORS headers
HEADERS="$TMP_DIR/origin.headers"
STATUS=$(curl -s -D "$HEADERS" -o /dev/null -w "%{http_code}" -X POST "$URL/rpc" \
  -H "Host: 127.0.0.1:${PORT}" \
  -H "Origin: https://evil.example" \
  -H "Content-Type: application/json" \
  -d '{"method":"daemon_status"}')
[[ "$STATUS" == "403" ]] || { echo "FAIL: expected 403 on Origin, got $STATUS"; exit 1; }
if grep -iq "^access-control-" "$HEADERS"; then
  echo "FAIL: CORS header emitted"
  exit 1
fi

# 3. Invalid Host header -> 403
STATUS=$(curl -s -o /dev/null -w "%{http_code}" -X POST "$URL/rpc" \
  -H "Host: attacker.example:${PORT}" \
  -H "Content-Type: application/json" \
  -d '{"method":"daemon_status"}')
[[ "$STATUS" == "403" ]] || { echo "FAIL: expected 403 on invalid Host, got $STATUS"; exit 1; }

# 4. Pair validly with the 5-minute single-use code -> 200 + bearer token
VALID_CODE="$(cat "$CODE_FILE")"
PAIR_JSON=$(curl -s -X POST "$URL/pair/approve" \
  -H "Host: 127.0.0.1:${PORT}" \
  -H "Content-Type: application/json" \
  -d "{\"code\":\"${VALID_CODE}\",\"clientName\":\"smoke-cli\"}")
TOKEN=$(python3 -c 'import json,sys; print(json.loads(sys.argv[1])["result"]["token"])' "$PAIR_JSON")
[[ -n "$TOKEN" ]] || { echo "FAIL: empty bearer token"; exit 1; }

# 4b. Replaying the single-use VALID_CODE MUST return 401
REPLAY_STATUS=$(curl -s -o /dev/null -w "%{http_code}" -X POST "$URL/pair/approve" \
  -H "Host: 127.0.0.1:${PORT}" \
  -H "Content-Type: application/json" \
  -d "{\"code\":\"${VALID_CODE}\",\"clientName\":\"replay-attacker\"}")
[[ "$REPLAY_STATUS" == "401" ]] || { echo "FAIL: expected 401 on replayed code, got $REPLAY_STATUS"; exit 1; }

# 5. Authenticated daemon_status + loop_enqueue -> 200
STATUS=$(curl -s -o /dev/null -w "%{http_code}" -X POST "$URL/rpc" \
  -H "Host: 127.0.0.1:${PORT}" \
  -H "Content-Type: application/json" \
  -H "Authorization: Bearer ${TOKEN}" \
  -d '{"method":"daemon_status"}')
[[ "$STATUS" == "200" ]] || { echo "FAIL: expected 200 on daemon_status, got $STATUS"; exit 1; }

STATUS=$(curl -s -o /dev/null -w "%{http_code}" -X POST "$URL/rpc" \
  -H "Host: 127.0.0.1:${PORT}" \
  -H "Content-Type: application/json" \
  -H "Authorization: Bearer ${TOKEN}" \
  -d '{"method":"loop_enqueue","params":{"projectId":"smoke-proj","title":"Smoke","prompt":"Verify daemon enqueue","startStage":"Audit"}}')
[[ "$STATUS" == "200" ]] || { echo "FAIL: expected 200 on loop_enqueue, got $STATUS"; exit 1; }

# 6. Remote probation promotion MUST be refused with 403 interactive_confirm_required
PROMO_BODY="$TMP_DIR/promo.json"
STATUS=$(curl -s -o "$PROMO_BODY" -w "%{http_code}" -X POST "$URL/rpc" \
  -H "Host: 127.0.0.1:${PORT}" \
  -H "Content-Type: application/json" \
  -H "Authorization: Bearer ${TOKEN}" \
  -d '{"method":"probation_decide","params":{"ruleId":"prob-1","decision":"promote"}}')
[[ "$STATUS" == "403" ]] || { echo "FAIL: expected 403 on remote promote, got $STATUS"; exit 1; }
grep -q "interactive_confirm_required" "$PROMO_BODY" || { echo "FAIL: missing interactive_confirm_required"; exit 1; }

# 7. 4 more bad pairing codes (5 total with replay 4b) trigger 429 lockout on the 6th attempt
for _ in 1 2 3 4; do
  BAD_STATUS=$(curl -s -o /dev/null -w "%{http_code}" -X POST "$URL/pair/approve" \
    -H "Host: 127.0.0.1:${PORT}" \
    -H "Content-Type: application/json" \
    -d '{"code":"wrong-code","clientName":"attacker"}')
  [[ "$BAD_STATUS" == "401" ]] || { echo "FAIL: expected 401 on bad code, got $BAD_STATUS"; exit 1; }
done
LOCK_STATUS=$(curl -s -o /dev/null -w "%{http_code}" -X POST "$URL/pair/approve" \
  -H "Host: 127.0.0.1:${PORT}" \
  -H "Content-Type: application/json" \
  -d '{"code":"wrong-code","clientName":"attacker"}')
[[ "$LOCK_STATUS" == "429" ]] || { echo "FAIL: expected 429 lockout, got $LOCK_STATUS"; exit 1; }

# 8. Graceful SIGTERM shutdown with zero orphan processes
kill -TERM "$DAEMON_PID"
wait "$DAEMON_PID"
DAEMON_PID=""

# 9. Default Unix domain socket mode is 0600 and removed cleanly on SIGTERM
SOCK_DIR="$TMP_DIR/uds-data"
SOCK_PATH="$SOCK_DIR/ti-daemon.sock"
"$BIN" run --data-dir "$SOCK_DIR" --socket "$SOCK_PATH" >"$TMP_DIR/uds.log" 2>&1 &
DAEMON_PID=$!
for _ in $(seq 1 40); do
  if [[ -S "$SOCK_PATH" ]]; then
    break
  fi
  sleep 0.1
done
[[ -S "$SOCK_PATH" ]] || { echo "FAIL: Unix socket not created"; exit 1; }
SOCK_MODE=$(python3 -c 'import os,sys; print(oct(os.stat(sys.argv[1]).st_mode & 0o777))' "$SOCK_PATH")
[[ "$SOCK_MODE" == "0o600" ]] || { echo "FAIL: expected 0o600 socket mode, got $SOCK_MODE"; exit 1; }
kill -TERM "$DAEMON_PID"
wait "$DAEMON_PID"
DAEMON_PID=""
[[ ! -e "$SOCK_PATH" ]] || { echo "FAIL: Unix socket not removed on SIGTERM"; exit 1; }

echo "PASS"
