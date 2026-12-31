#!/usr/bin/env bash
# Unit-level patch break (spec section 8.3): builds the Goose tree without
# patch NNNN but with that patch's proving-test hunks, runs the patch's tests,
# and passes only when a `ti_patch_` test runs and FAILS. A compile error
# fails the break (the proving test must build without the patch and catch
# the missing behavior at run time), and so does a run where every test
# passes or no test ran. Patches in goose.lock's never_skip are refused.
#
# Usage: harness/tools/patch_break.sh NNNN
set -uo pipefail

HARNESS="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
[ $# -eq 1 ] && [[ "$1" =~ ^[0-9]{4}$ ]] || {
  echo "usage: patch_break.sh NNNN" >&2
  exit 2
}
LOG="$(mktemp)"
trap 'rm -f "$LOG"' EXIT
TI_SKIP_PATCH="$1" TI_SKIP_PATCH_KEEP_TESTS=1 "$HARNESS/test-patches.sh" "$1" >"$LOG" 2>&1
code=$?
if grep -q 'does not apply\|has no proving-test hunks' "$LOG"; then
  tail -5 "$LOG"
  echo "FAIL break patch-$1: the break tree could not be prepared"
  exit 1
fi
if grep -q 'never skipped' "$LOG"; then
  tail -1 "$LOG"
  echo "FAIL break patch-$1: this patch is never skipped"
  exit 1
fi
if grep -q '^error\[E' "$LOG"; then
  grep -m3 '^error\[E' "$LOG"
  echo "FAIL break patch-$1: the break tree does not compile, so no proving test ran"
  exit 1
fi
if [ "$code" -eq 0 ]; then
  grep -E '^test .*ti_patch|TESTS' "$LOG"
  echo "FAIL break patch-$1: the proving tests passed without the patch"
  exit 1
fi
if grep -Eq '^test .*ti_patch_[0-9]+.* FAILED' "$LOG"; then
  grep -E '^test .*ti_patch_[0-9]+.* FAILED' "$LOG"
  echo "PASS break patch-$1: the proving test fails without the patch"
else
  tail -20 "$LOG"
  echo "FAIL break patch-$1: no ti_patch_ test failed"
  exit 1
fi
