#!/usr/bin/env bash
# CI-03: ui/src/core/types.gen.ts must match the Rust types in ti-core.
# Regenerates the file with ts-rs, then fails if git sees any difference.
set -euo pipefail
cd "$(dirname "$0")/../.."

GEN=ui/src/core/types.gen.ts
cargo test --quiet -p ti-core export_bindings >/dev/null

if ! git ls-files --error-unmatch "$GEN" >/dev/null 2>&1; then
  echo "FAIL: $GEN is not tracked by git"
  exit 1
fi
if ! git diff --exit-code -- "$GEN"; then
  echo "FAIL: $GEN is stale. Run 'pnpm gen:types' and commit the result."
  exit 1
fi
echo "PASS: $GEN is up to date"
