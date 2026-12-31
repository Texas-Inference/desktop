#!/usr/bin/env python3
"""Verify that release builds refuse every test-only feature in ti-core and ti-pathguard."""

from __future__ import annotations

import os
import pathlib
import re
import subprocess
import sys
import tomllib

ROOT = pathlib.Path(__file__).resolve().parents[2]
CRATES = [
    ("ti-core", ROOT / "crates" / "ti-core" / "Cargo.toml", ("breaks", "test-upstream")),
    ("ti-pathguard", ROOT / "crates" / "ti-pathguard" / "Cargo.toml", ("breaks",)),
]
EXPECTED_RE = re.compile(r"TI_RELEASE_BUILD|release build")


def main() -> int:
    checked: list[str] = []
    for pkg, manifest, candidates in CRATES:
        if not manifest.is_file():
            continue
        with manifest.open("rb") as f:
            data = tomllib.load(f)
        feats = data.get("features", {})
        for feat in candidates:
            if feat not in feats:
                continue
            env = dict(os.environ)
            env["TI_RELEASE_BUILD"] = "1"
            env["CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS"] = "true"
            proc = subprocess.run(
                ["cargo", "check", "-p", pkg, "--release", "--features", feat],
                cwd=ROOT,
                env=env,
                capture_output=True,
                text=True,
                check=False,
            )
            out = proc.stdout + proc.stderr
            if proc.returncode == 0:
                print(f"FAIL: release build accepted {pkg} feature {feat}", file=sys.stderr)
                return 1
            if not EXPECTED_RE.search(out):
                print(
                    f"FAIL: cargo check failed for an unexpected reason on {pkg}/{feat}:\n{out}",
                    file=sys.stderr,
                )
                return 1
            checked.append(f"{pkg}/{feat}")
    if not checked:
        print("SKIP: no test-only features present on this branch")
        return 0
    print(f"PASS: release builds refuse {' '.join(checked)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
