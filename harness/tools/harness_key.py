#!/usr/bin/env python3
"""Prints the content key of a ti-agent build: the SHA-256 (first 16 hex
digits) of goose.lock, every patch, build.sh, build.ps1, verify-strings.txt,
the license configs (about.toml, about.hbs, advisories-accepted.toml,
deny.toml), and the tools build.sh runs, plus the break or feature variant. The harness
workflow names its cache and artifacts with this key, and
`pnpm harness:fetch` finds the artifact by it.

Usage: harness_key.py [--skip-patch NNNN] [--extra-features a,b] [--keep-tests]
"""

import argparse
import hashlib
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
HARNESS = os.path.dirname(HERE)


def inputs() -> list[str]:
    files = [
        "goose.lock",
        "build.sh",
        "build.ps1",
        "verify-strings.txt",
        "about.toml",
        "about.hbs",
        "advisories-accepted.toml",
        os.path.join("..", "deny.toml"),
    ]
    files += sorted(os.path.join("patches", name) for name in os.listdir(os.path.join(HARNESS, "patches")))
    files += sorted(os.path.join("tools", name) for name in os.listdir(HERE) if name.endswith(".py"))
    return files


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--skip-patch", default="")
    parser.add_argument("--extra-features", default="")
    parser.add_argument("--keep-tests", action="store_true")
    args = parser.parse_args()
    digest = hashlib.sha256()
    for name in inputs():
        digest.update(name.replace(os.sep, "/").encode() + b"\0")
        with open(os.path.join(HARNESS, name), "rb") as handle:
            # Line endings are normalized, so a Windows checkout gets the same key.
            digest.update(handle.read().replace(b"\r\n", b"\n") + b"\0")
    digest.update(f"skip={args.skip_patch};features={args.extra_features};tests={args.keep_tests}".encode())
    print(digest.hexdigest()[:16])
    return 0


if __name__ == "__main__":
    sys.exit(main())
