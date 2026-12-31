#!/usr/bin/env bash
# Runs the Rust unit tests the Goose patches carry, in the patched Goose tree.
#
# Usage: harness/test-patches.sh [NNNN]
#   With NNNN, runs only that patch's proving tests (`ti_patch_NNNN`).
#
# Each patch marks its proving tests `ti_patch_<nnnn>_*`. They live in the
# goose and oi-kit-agent crates, plus goose integration tests named
# tests/ti_patch_<nnnn>_*.rs (0005 over ACP, 0011 on the binary). Honors TI_SKIP_PATCH and
# TI_SKIP_PATCH_KEEP_TESTS like build.sh, which is how harness/tools/
# patch_break.sh proves each patch's test fails without the patch.
#
# Prints a summary line `TESTS passed=<n> failed=<n>` and exits non-zero when
# the tree does not build, a test fails, or no test ran.
set -euo pipefail

HARNESS="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PYTHON="${PYTHON:-python3}"
die() {
  echo "harness/test-patches.sh: FAIL: $*" >&2
  exit 1
}

FILTER="ti_patch_"
if [ $# -ge 1 ]; then
  [[ "$1" =~ ^[0-9]{4}$ ]] || die "patch number must be four digits, got '$1'"
  FILTER="ti_patch_$1"
fi

"$HARNESS/build.sh" --prepare-only
LOCK_VARS="$("$PYTHON" "$HARNESS/tools/lock.py" "$HARNESS/goose.lock" sh)"
eval "$LOCK_VARS"
GOOSE_DIR="${TI_GOOSE_DIR:-$HARNESS/work/goose}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HARNESS/work/target}"
export GOOSE_DISABLE_KEYRING=1

LOG="$(mktemp)"
trap 'rm -f "$LOG"' EXIT
status=0
run() {
  echo "==> cargo $*"
  (cd "$GOOSE_DIR" && cargo "$@") 2>&1 | tee -a "$LOG" || status=1
}
run test --locked -p goose --no-default-features --features "$LOCK_FEATURES" --lib -- "$FILTER"
run test --locked -p oi-kit-agent --no-default-features --features rustls-tls --lib -- "$FILTER"
for test_file in "$GOOSE_DIR"/crates/goose/tests/ti_patch_*.rs; do
  [ -f "$test_file" ] || continue
  name="$(basename "$test_file" .rs)"
  if [[ "$name" == "$FILTER"* ]]; then
    run test --locked -p goose --no-default-features --features "$LOCK_FEATURES" --test "$name"
  fi
done

passed="$(grep -Eo 'test result: [A-Za-z]+\. [0-9]+ passed' "$LOG" | awk '{s+=$4} END {print s+0}')"
failed="$(grep -Eo '[0-9]+ failed' "$LOG" | awk '{s+=$1} END {print s+0}')"
echo "TESTS passed=$passed failed=$failed"
[ "$status" = 0 ] || die "a test failed or the patched tree did not build"
[ "$passed" -gt 0 ] || die "no test matched $FILTER"
echo "PASS patch tests ($FILTER)"
