#!/usr/bin/env bash
# Builds ti-agent, the custom goose-acp (spec section 8.2), on macOS and Linux.
# build.ps1 is the Windows twin.
#
# Usage: harness/build.sh [--target TRIPLE] [--prepare-only | --source-only]
#   --source-only   fetch and verify the pinned, unpatched source, then stop
#   --prepare-only  also apply the patches, then stop
#
# Steps: fetch the pinned Goose commit (sparse, blob-less), verify the SHA,
# apply harness/patches in order (git apply --check first), cargo build with
# the profile and features in goose.lock, verify (version, CI-01 strings,
# linkage), notices and cargo-deny (CI-02), then strip and copy to
# harness/out/<triple>/ti-agent-<triple>.
#
# Environment:
#   TI_SKIP_PATCH=NNNN          skip one patch (patch break, spec 8.3)
#   TI_SKIP_PATCH_KEEP_TESTS=1  with TI_SKIP_PATCH, still apply that patch's
#                               proving-test hunks (unit-level break)
#   TI_EXTRA_FEATURES=a,b       extra Goose features (CI-01 and EG-02 breaks)
#   TI_GOOSE_DIR=PATH           Goose work tree (default harness/work/goose)
#   TI_SKIP_LICENSES=1          skip notices and cargo-deny (break builds only)
#   TI_LOCAL_PROFILE=NAME       local proof only: build with another cargo
#                               profile than goose.lock's (CI never sets it)
#   CARGO_TARGET_DIR            default harness/work/target
set -euo pipefail

HARNESS="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$HARNESS/.." && pwd)"
TOOLS="$HARNESS/tools"
PYTHON="${PYTHON:-python3}"

die() {
  echo "harness/build.sh: FAIL: $*" >&2
  exit 1
}
step() { echo "==> $*"; }

TARGET=""
PREPARE_ONLY=0
SOURCE_ONLY=0
while [ $# -gt 0 ]; do
  case "$1" in
    --target)
      [ $# -ge 2 ] || die "--target needs a value"
      TARGET="$2"
      shift 2
      ;;
    --prepare-only)
      PREPARE_ONLY=1
      shift
      ;;
    --source-only)
      SOURCE_ONLY=1
      shift
      ;;
    -h | --help)
      sed -n '2,27p' "$0"
      exit 0
      ;;
    *) die "unknown argument: $1" ;;
  esac
done

command -v git >/dev/null || die "git is not installed"
command -v "$PYTHON" >/dev/null || die "$PYTHON is not installed (3.11 or newer is needed)"
command -v cargo >/dev/null || die "cargo is not installed"

LOCK_VARS="$("$PYTHON" "$TOOLS/lock.py" "$HARNESS/goose.lock" sh)" || die "could not read harness/goose.lock"
eval "$LOCK_VARS"

if [ -z "$TARGET" ]; then
  TARGET="$(rustc -vV | sed -n 's/^host: //p')"
  [ -n "$TARGET" ] || die "could not find the host target triple; pass --target"
fi
case "$TARGET" in
  *-apple-darwin | *-linux-gnu) ;;
  *-windows-msvc) die "use harness/build.ps1 for $TARGET" ;;
  *) die "unsupported target $TARGET" ;;
esac

GOOSE_DIR="${TI_GOOSE_DIR:-$HARNESS/work/goose}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HARNESS/work/target}"
OUT="$HARNESS/out/$TARGET"
SKIP="${TI_SKIP_PATCH:-}"
if [ -n "$SKIP" ] && ! [[ "$SKIP" =~ ^[0-9]{4}$ ]]; then
  die "TI_SKIP_PATCH must be a four digit patch number, got '$SKIP'"
fi

# 1. Fetch the pinned commit: shallow, blob-less, sparse (crates and root files).
step "Goose $LOCK_COMMIT into $GOOSE_DIR"
if [ ! -d "$GOOSE_DIR/.git" ]; then
  mkdir -p "$GOOSE_DIR"
  git -C "$GOOSE_DIR" init -q || die "git init failed"
  git -C "$GOOSE_DIR" remote add origin "$LOCK_REPO" || die "git remote add failed"
fi
git -C "$GOOSE_DIR" sparse-checkout set --no-cone \
  '/crates/' '/.cargo/' '/Cargo.toml' '/Cargo.lock' '/rust-toolchain.toml' '/LICENSE' '/NOTICE' \
  || die "git sparse-checkout failed"
if ! git -C "$GOOSE_DIR" cat-file -e "$LOCK_COMMIT^{commit}" 2>/dev/null; then
  git -C "$GOOSE_DIR" fetch -q --depth 1 --filter=blob:none origin "$LOCK_COMMIT" \
    || die "could not fetch $LOCK_COMMIT from $LOCK_REPO"
fi
git -C "$GOOSE_DIR" checkout -q --force --detach "$LOCK_COMMIT" || die "git checkout failed"
git -C "$GOOSE_DIR" clean -q -fdx || die "git clean failed"
ACTUAL="$(git -C "$GOOSE_DIR" rev-parse HEAD)"
[ "$ACTUAL" = "$LOCK_COMMIT" ] || die "checked-out commit $ACTUAL is not the pinned $LOCK_COMMIT"
echo "PASS commit: $ACTUAL"
if [ "$SOURCE_ONLY" = 1 ]; then
  echo "Pinned Goose source at $GOOSE_DIR"
  exit 0
fi

# 2. Apply exactly the patches goose.lock lists, in its order.
for never in $LOCK_NEVER_SKIP; do
  [ "$SKIP" != "$never" ] || die "patch $never holds code other patches build on and is never skipped"
done
read -r -a LISTED_ARR <<<"$LOCK_PATCHES"
ON_DISK_ARR=()
for file in "$HARNESS"/patches/* "$HARNESS"/patches/.[!.]*; do
  [ -e "$file" ] && ON_DISK_ARR+=("$(basename "$file")")
done
ON_DISK="$(printf '%s\n' "${ON_DISK_ARR[@]}" | LC_ALL=C sort)"
LISTED="$(printf '%s\n' "${LISTED_ARR[@]}" | LC_ALL=C sort)"
if [ "$ON_DISK" != "$LISTED" ]; then
  echo "harness/patches: $(echo "$ON_DISK" | tr '\n' ' ')" >&2
  echo "goose.lock:      $(echo "$LISTED" | tr '\n' ' ')" >&2
  die "harness/patches does not hold exactly the patches goose.lock lists"
fi
PATCHES=()
for name in "${LISTED_ARR[@]}"; do
  PATCHES+=("$HARNESS/patches/$name")
done
SKIPPED=0
for patch in "${PATCHES[@]}"; do
  number="$(basename "$patch" | cut -c1-4)"
  if [ "$number" = "$SKIP" ]; then
    SKIPPED=1
    if [ "${TI_SKIP_PATCH_KEEP_TESTS:-0}" = "1" ]; then
      tests_only="$(mktemp)"
      "$PYTHON" "$TOOLS/patch_tests_only.py" "$number" "$patch" "$tests_only" \
        || die "patch $number has no proving-test hunks"
      git -C "$GOOSE_DIR" apply --check "$tests_only" || die "the test hunks of patch $number do not apply"
      git -C "$GOOSE_DIR" apply "$tests_only"
      rm -f "$tests_only"
      echo "SKIP patch $number (its proving-test hunks applied)"
    else
      echo "SKIP patch $number (TI_SKIP_PATCH)"
    fi
    continue
  fi
  git -C "$GOOSE_DIR" apply --check "$patch" || die "patch $(basename "$patch") does not apply to $LOCK_COMMIT"
  git -C "$GOOSE_DIR" apply "$patch"
  echo "PASS patch $(basename "$patch")"
done
[ -z "$SKIP" ] || [ "$SKIPPED" = 1 ] || die "TI_SKIP_PATCH=$SKIP names no patch"

if [ "$PREPARE_ONLY" = 1 ]; then
  echo "Prepared patched Goose tree at $GOOSE_DIR"
  exit 0
fi

# 3. Build.
PROFILE="${TI_LOCAL_PROFILE:-$LOCK_PROFILE}"
if [ -n "${TI_LOCAL_PROFILE:-}" ]; then
  [ -z "${CI:-}" ] || die "TI_LOCAL_PROFILE is for local proof only and must not be set in CI"
  echo "NOTE: local proof build with profile '$PROFILE', not the shipped '$LOCK_PROFILE'"
fi
PROFILE_ENV="$(echo "$PROFILE" | tr '[:lower:]-' '[:upper:]_')"
for override in $LOCK_PROFILE_OVERRIDES; do
  export "CARGO_PROFILE_${PROFILE_ENV}_${override%%=*}=${override#*=}"
done
FEATURES="$LOCK_FEATURES"
if [ -n "${TI_EXTRA_FEATURES:-}" ]; then
  FEATURES="$FEATURES,$TI_EXTRA_FEATURES"
fi
CARGO_ARGS=(build --locked -p "$LOCK_PACKAGE" --bin "$LOCK_BIN" --profile "$PROFILE" --features "$FEATURES" --target "$TARGET")
if [ "$LOCK_NO_DEFAULT_FEATURES" = 1 ]; then
  CARGO_ARGS+=(--no-default-features)
fi
step "cargo ${CARGO_ARGS[*]}"
BUILD_START="$(date +%s)"
(cd "$GOOSE_DIR" && cargo "${CARGO_ARGS[@]}") || die "cargo build failed"
BUILD_SECONDS=$(($(date +%s) - BUILD_START))
git -C "$GOOSE_DIR" diff --quiet -- Cargo.lock || die "the build changed Goose's Cargo.lock"
BIN="$CARGO_TARGET_DIR/$TARGET/$PROFILE/$LOCK_BIN"
[ -x "$BIN" ] || die "built binary not found at $BIN"

# 4. Verify: version, CI-01 strings, linkage.
CROSS_NO_ROSETTA=0
if [ "$TARGET" = "x86_64-apple-darwin" ] && [ "$(uname -m)" = "arm64" ] && ! arch -x86_64 /usr/bin/true >/dev/null 2>&1; then
  CROSS_NO_ROSETTA=1
fi
VERIFY_ARGS=(--binary "$BIN" --target "$TARGET" --version-line "goose-acp $LOCK_CRATE_VERSION" --strings "$HARNESS/verify-strings.txt")
if [ "$CROSS_NO_ROSETTA" = 1 ]; then
  echo "SKIP version check: cross-compiling $TARGET on arm64 without Rosetta 2"
  VERIFY_ARGS+=(--skip-version)
fi
step "verify $BIN"
"$PYTHON" "$TOOLS/verify_binary.py" "${VERIFY_ARGS[@]}" \
  || die "verify failed (CI-01)"

rm -rf "$OUT"
mkdir -p "$OUT"

# 5. Notices and cargo-deny (CI-02).
if [ "${TI_SKIP_LICENSES:-0}" = 1 ]; then
  [ -n "$SKIP${TI_EXTRA_FEATURES:-}" ] || die "TI_SKIP_LICENSES is only for break builds"
  echo "SKIP notices and cargo-deny (break build)"
else
  command -v cargo-about >/dev/null || die "cargo-about is not installed (cargo install --locked cargo-about --features cli)"
  command -v cargo-deny >/dev/null || die "cargo-deny is not installed (cargo install --locked cargo-deny)"
  step "cargo about generate"
  ABOUT_OUT="$(mktemp)"
  (cd "$GOOSE_DIR" && cargo about generate --locked --manifest-path crates/goose/Cargo.toml \
    --config "$HARNESS/about.toml" --no-default-features --features "${FEATURES//,/ }" \
    --target "$TARGET" --fail "$HARNESS/about.hbs" -o "$ABOUT_OUT") || die "cargo about failed (a license is outside the allowlist or unknown)"
  "$PYTHON" "$TOOLS/write_notices.py" --goose "$GOOSE_DIR" --commit "$LOCK_COMMIT" --repo "$LOCK_REPO" \
    --patches "$HARNESS/patches" --about "$ABOUT_OUT" --out "$OUT/THIRD_PARTY_NOTICES-ti-agent.txt" \
    || die "could not write the notices file"
  rm -f "$ABOUT_OUT"
  # Goose's own workspace crates use path dependencies without a version,
  # which cargo-deny reports as wildcards; the app workspace denies them.
  step "cargo deny check licenses advisories bans sources"
  DENY_CONFIG="$(mktemp)"
  "$PYTHON" "$TOOLS/deny_config.py" "$REPO/deny.toml" "$HARNESS/advisories-accepted.toml" "$DENY_CONFIG" \
    || die "could not merge advisories-accepted.toml"
  (cd "$GOOSE_DIR" && cargo deny --manifest-path crates/goose/Cargo.toml --config "$DENY_CONFIG" \
    --no-default-features --features "$FEATURES" --target "$TARGET" --locked \
    check --allow wildcard licenses advisories bans sources) || die "cargo deny failed (CI-02)"
  rm -f "$DENY_CONFIG"
  echo "PASS CI-02: licenses, advisories, bans, and sources for the goose-acp tree"
fi

# 6. Strip, keep the debug file, copy, measure.
step "strip and copy to $OUT"
FINAL="$OUT/ti-agent-$TARGET"
rm -f "$FINAL"
cp "$BIN" "$FINAL"
case "$TARGET" in
  *-apple-darwin)
    DSYM="$CARGO_TARGET_DIR/$TARGET/$PROFILE/$LOCK_BIN.dSYM"
    if [ -d "$DSYM" ]; then
      # Cargo makes this path a relative symlink into deps/: copy what it
      # points at, or the artifact upload finds only a dangling link.
      cp -RL "$DSYM" "$OUT/ti-agent-$TARGET.dSYM"
    else
      dsymutil "$FINAL" -o "$OUT/ti-agent-$TARGET.dSYM" || die "dsymutil failed"
    fi
    strip -x "$FINAL" || die "strip failed"
    # strip invalidates the linker's ad hoc signature; Apple silicon refuses
    # to run an unsigned binary.
    codesign --force --sign - "$FINAL" || die "codesign failed"
    ;;
  *-linux-gnu)
    objcopy --only-keep-debug "$FINAL" "$FINAL.debug" || die "objcopy --only-keep-debug failed"
    DWP="$CARGO_TARGET_DIR/$TARGET/$PROFILE/$LOCK_BIN.dwp"
    if [ -f "$DWP" ]; then
      cp "$DWP" "$FINAL.dwp"
    fi
    strip --strip-all "$FINAL" || die "strip failed"
    objcopy --add-gnu-debuglink="$FINAL.debug" "$FINAL" || die "objcopy --add-gnu-debuglink failed"
    ;;
esac
chmod 755 "$FINAL"
if [ "$CROSS_NO_ROSETTA" = 1 ]; then
  echo "SKIP runtime check: cross-compiling $TARGET on arm64 without Rosetta 2"
  INIT_MS=0
else
  "$FINAL" --version >/dev/null || die "the stripped binary does not run"
  "$PYTHON" "$TOOLS/acp_init_time.py" "$FINAL" --json "$OUT/init.json" || die "ti-agent did not answer ACP initialize"
  INIT_MS="$("$PYTHON" -c 'import json,sys; print(json.load(open(sys.argv[1]))["initialize_ms"])' "$OUT/init.json")"
fi
SIZE="$(wc -c <"$FINAL" | tr -d ' ')"
KEY_ARGS=(--skip-patch "$SKIP" --extra-features "${TI_EXTRA_FEATURES:-}")
KEY="$("$PYTHON" "$TOOLS/harness_key.py" "${KEY_ARGS[@]}")"
cat >"$OUT/build-info.json" <<EOF
{"target": "$TARGET", "key": "$KEY", "commit": "$LOCK_COMMIT", "profile": "$PROFILE", "features": "$FEATURES", "skip_patch": "$SKIP", "size_bytes": $SIZE, "initialize_ms": $INIT_MS, "build_seconds": $BUILD_SECONDS}
EOF
rm -f "$OUT/init.json"
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  {
    echo "### ti-agent $TARGET"
    echo ""
    echo "| Profile | Features | Skipped patch | Size (bytes) | ACP initialize (ms) | Build (s) |"
    echo "|---|---|---|---|---|---|"
    echo "| $PROFILE | $FEATURES | ${SKIP:-none} | $SIZE | $INIT_MS | $BUILD_SECONDS |"
  } >>"$GITHUB_STEP_SUMMARY"
fi
echo "PASS ti-agent $TARGET: $SIZE bytes, initialize in $INIT_MS ms, build $BUILD_SECONDS s"
echo "Output: $OUT"
