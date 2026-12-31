#!/usr/bin/env python3
"""Keeps only the proving-test hunks of one Goose patch.

A patch marks each hunk that holds its own test with a line containing
`ti-patch-test <nnnn>`. A break build (TI_SKIP_PATCH with
TI_SKIP_PATCH_KEEP_TESTS=1) skips the patch's code but applies these hunks, so
the patch's named test runs against Goose without the change and must fail.

Usage: patch_tests_only.py <nnnn> <in.patch> <out.patch>
Exits 1 when the patch has no test hunk.
"""

import re
import sys


def split_files(text: str) -> tuple[str, list[str]]:
    parts = re.split(r"(?m)^(?=diff --git )", text)
    return parts[0], parts[1:]


def split_hunks(section: str) -> tuple[str, list[str]]:
    parts = re.split(r"(?m)^(?=@@ )", section)
    return parts[0], parts[1:]


def strip_trailer(hunk: str) -> str:
    # format-patch ends the last hunk with "-- \n<version>"; drop it.
    return re.split(r"(?m)^-- \n", hunk)[0]


def main() -> int:
    if len(sys.argv) != 4:
        print(__doc__, file=sys.stderr)
        return 2
    number, source, target = sys.argv[1:]
    marker = f"ti-patch-test {number}"
    with open(source, encoding="utf-8") as handle:
        _, files = split_files(handle.read())
    kept = []
    for section in files:
        header, hunks = split_hunks(strip_trailer(section))
        chosen = [hunk for hunk in hunks if marker in hunk]
        if chosen:
            kept.append(header + "".join(chosen))
    if not kept:
        print(f"patch {number} has no hunk marked '{marker}'", file=sys.stderr)
        return 1
    with open(target, "w", encoding="utf-8") as handle:
        handle.write("".join(kept))
    return 0


if __name__ == "__main__":
    sys.exit(main())
