#!/usr/bin/env python3
"""CI-06: environment names checked against the pinned Goose source.

- Every line of harness/env-names.txt is `NAME goose|external consumer`, with
  no duplicate names.
- Every `goose` name appears as a whole token in a .rs file under the Goose
  checkout's crates/ folder (the pinned, unpatched source).
- When an env builder file is given and exists, every name it sets
  (`.env("NAME"`, `insert("NAME"`, or `("NAME", ` in the file) is listed.

Usage: check_env_names.py --names harness/env-names.txt --goose DIR
                          [--builder crates/ti-core/src/harness/env.rs]
Prints PASS or FAIL and exits 1 on failure.
"""

import argparse
import os
import re
import sys

NAME = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*(\*)?$")
SET_CALL = re.compile(r'(?:\.env|insert|set)\(\s*"([A-Za-z_][A-Za-z0-9_]*)"|\(\s*"([A-Z_][A-Z0-9_]*)"\s*,')


def parse_names(path: str) -> tuple[dict[str, str], list[str]]:
    names: dict[str, str] = {}
    errors = []
    with open(path, encoding="utf-8") as handle:
        for number, line in enumerate(handle, 1):
            line = line.strip()
            if not line or line.startswith("#"):
                continue
            fields = line.split(None, 2)
            if len(fields) < 3 or fields[1] not in ("goose", "external") or not NAME.match(fields[0]):
                errors.append(f"line {number}: expected 'NAME goose|external consumer': {line}")
                continue
            if fields[0] in names:
                errors.append(f"line {number}: duplicate name {fields[0]}")
                continue
            names[fields[0]] = fields[1]
    return names, errors


def goose_tokens(goose_dir: str, wanted: set[str]) -> set[str]:
    found: set[str] = set()
    pattern = re.compile(r"\b(" + "|".join(re.escape(name) for name in sorted(wanted)) + r")\b")
    for folder, _, files in os.walk(os.path.join(goose_dir, "crates")):
        for file in files:
            if not file.endswith(".rs"):
                continue
            with open(os.path.join(folder, file), encoding="utf-8", errors="replace") as handle:
                found.update(pattern.findall(handle.read()))
            if found == wanted:
                return found
    return found


def listed(name: str, names: dict[str, str]) -> bool:
    if name in names:
        return True
    return any(key.endswith("*") and name.startswith(key[:-1]) for key in names)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--names", required=True)
    parser.add_argument("--goose", required=True)
    parser.add_argument("--builder")
    args = parser.parse_args()

    names, errors = parse_names(args.names)
    if not os.path.isdir(os.path.join(args.goose, "crates")):
        errors.append(f"no Goose checkout at {args.goose}")
    else:
        wanted = {name for name, kind in names.items() if kind == "goose"}
        missing = sorted(wanted - goose_tokens(args.goose, wanted))
        errors += [f"{name} is marked goose but is not a token in the pinned Goose source" for name in missing]

    if args.builder:
        if os.path.isfile(args.builder):
            with open(args.builder, encoding="utf-8") as handle:
                text = handle.read()
            used = {first or second for first, second in SET_CALL.findall(text)}
            errors += [
                f"{name} is set by {args.builder} but is not in {args.names}"
                for name in sorted(used)
                if not listed(name, names)
            ]
        else:
            print(f"NOTE CI-06: {args.builder} does not exist yet (delivery step 5)")

    if errors:
        for error in errors:
            print(f"FAIL CI-06: {error}")
        return 1
    goose_count = sum(1 for kind in names.values() if kind == "goose")
    print(f"PASS CI-06: {len(names)} names, {goose_count} goose names found in the pinned source")
    return 0


if __name__ == "__main__":
    sys.exit(main())
