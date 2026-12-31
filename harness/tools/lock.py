#!/usr/bin/env python3
"""Prints harness/goose.lock as shell or PowerShell assignments.

Usage: lock.py <goose.lock> sh|ps1
"""

import sys
import tomllib

PROFILE_KEYS = {
    "panic": "PANIC",
    "strip": "STRIP",
    "debug": "DEBUG",
    "split-debuginfo": "SPLIT_DEBUGINFO",
}


def main() -> int:
    if len(sys.argv) != 3 or sys.argv[2] not in ("sh", "ps1"):
        print(__doc__, file=sys.stderr)
        return 2
    with open(sys.argv[1], "rb") as handle:
        lock = tomllib.load(handle)
    required = ("repo", "commit", "crate_version", "package", "bin", "profile", "features", "patches")
    missing = [key for key in required if key not in lock]
    if missing:
        print(f"goose.lock is missing: {', '.join(missing)}", file=sys.stderr)
        return 1
    values = {
        "LOCK_REPO": lock["repo"],
        "LOCK_COMMIT": lock["commit"],
        "LOCK_CRATE_VERSION": lock["crate_version"],
        "LOCK_PACKAGE": lock["package"],
        "LOCK_BIN": lock["bin"],
        "LOCK_PROFILE": lock["profile"],
        "LOCK_FEATURES": ",".join(lock["features"]),
        "LOCK_NO_DEFAULT_FEATURES": "1" if lock.get("no_default_features") else "0",
        "LOCK_PATCHES": " ".join(lock["patches"]),
        "LOCK_NEVER_SKIP": " ".join(lock.get("never_skip", [])),
    }
    names = lock["patches"]
    if len(set(names)) != len(names) or any(" " in name or "/" in name for name in names):
        print("goose.lock patches must be unique plain file names", file=sys.stderr)
        return 1
    overrides = []
    for key, value in lock.get("profile_overrides", {}).items():
        if key not in PROFILE_KEYS:
            print(f"goose.lock has an unknown profile override: {key}", file=sys.stderr)
            return 1
        overrides.append(f"{PROFILE_KEYS[key]}={value}")
    values["LOCK_PROFILE_OVERRIDES"] = " ".join(overrides)
    for name, value in values.items():
        if sys.argv[2] == "sh":
            escaped = value.replace("'", "'\\''")
            print(f"{name}='{escaped}'")
        else:
            escaped = value.replace("'", "''")
            print(f"${name} = '{escaped}'")
    return 0


if __name__ == "__main__":
    sys.exit(main())
