#!/usr/bin/env python3
"""Writes the third-party notices for ti-agent (spec section 8.2 step 5).

Contents: the Goose source and commit, Goose's LICENSE text (Apache-2.0), its
NOTICE file when the pinned commit has one, one line per patch ("Modified by
Texas Inference: <summary>"), then the cargo-about output for the goose-acp
dependency tree.

Usage: write_notices.py --goose DIR --commit SHA --repo URL --patches DIR
                        --about FILE --out FILE
"""

import argparse
import os
import sys


def main() -> int:
    parser = argparse.ArgumentParser()
    for name in ("--goose", "--commit", "--repo", "--patches", "--about", "--out"):
        parser.add_argument(name, required=True)
    args = parser.parse_args()

    license_path = os.path.join(args.goose, "LICENSE")
    if not os.path.isfile(license_path):
        print(f"Goose LICENSE not found at {license_path}", file=sys.stderr)
        return 1
    parts = [
        "THIRD-PARTY NOTICES FOR ti-agent",
        "",
        "ti-agent is a modified build of the goose-acp binary of Goose",
        f"({args.repo}, commit {args.commit}), licensed under the Apache License 2.0.",
        "",
        "Modifications:",
    ]
    patches = sorted(name for name in os.listdir(args.patches) if name.endswith(".patch"))
    if not patches:
        print("no patches found", file=sys.stderr)
        return 1
    for name in patches:
        with open(os.path.join(args.patches, name), encoding="utf-8") as handle:
            header = handle.readline().strip()
        prefix = "Texas Inference patch "
        if not header.startswith(prefix):
            print(f"{name} has no 'Texas Inference patch' header line", file=sys.stderr)
            return 1
        parts.append(f"Modified by Texas Inference: {header[len(prefix):]}")
    parts += ["", "=" * 78, "Goose LICENSE", "=" * 78, ""]
    with open(license_path, encoding="utf-8") as handle:
        parts.append(handle.read().rstrip())
    notice_path = os.path.join(args.goose, "NOTICE")
    parts += ["", "=" * 78, "Goose NOTICE", "=" * 78, ""]
    if os.path.isfile(notice_path):
        with open(notice_path, encoding="utf-8") as handle:
            parts.append(handle.read().rstrip())
    else:
        parts.append(f"The Goose source at commit {args.commit} has no NOTICE file.")
    parts += ["", "=" * 78, "Dependencies of goose-acp", "=" * 78, ""]
    with open(args.about, encoding="utf-8") as handle:
        about = handle.read().strip()
    if not about:
        print("cargo-about output is empty", file=sys.stderr)
        return 1
    parts.append(about)
    with open(args.out, "w", encoding="utf-8") as handle:
        handle.write("\n".join(parts) + "\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
