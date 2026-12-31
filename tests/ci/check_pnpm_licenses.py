#!/usr/bin/env python3
"""CI-02 for the UI: every production npm dependency carries a license
expression the allowlist satisfies (`OR` needs one allowed side, `AND` needs
both). The allowlist is the one in deny.toml.

Usage: check_pnpm_licenses.py [licenses.json] [--deny deny.toml]
Without a file, runs `pnpm licenses list --json --prod`.
Prints PASS or FAIL and exits 1 on failure.
"""

import argparse
import json
import re
import subprocess
import sys
import tomllib


def satisfied(expression: str, allowed: set[str]) -> bool:
    tokens = re.findall(r"\(|\)|[^\s()]+", expression)
    position = 0

    def parse_or() -> bool:
        nonlocal position
        result = parse_and()
        while position < len(tokens) and tokens[position].upper() == "OR":
            position += 1
            right = parse_and()
            result = result or right
        return result

    def parse_and() -> bool:
        nonlocal position
        result = parse_atom()
        while position < len(tokens) and tokens[position].upper() == "AND":
            position += 1
            right = parse_atom()
            result = result and right
        return result

    def parse_atom() -> bool:
        nonlocal position
        if position >= len(tokens):
            return False
        token = tokens[position]
        position += 1
        if token == "(":
            result = parse_or()
            if position < len(tokens) and tokens[position] == ")":
                position += 1
            return result
        if position + 1 < len(tokens) and tokens[position].upper() == "WITH":
            position += 2
            return False
        return token in allowed

    if not tokens:
        return False
    result = parse_or()
    return result and position == len(tokens)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("licenses", nargs="?")
    parser.add_argument("--deny", default="deny.toml")
    args = parser.parse_args()
    with open(args.deny, "rb") as handle:
        allowed = set(tomllib.load(handle)["licenses"]["allow"])
    if args.licenses:
        with open(args.licenses, encoding="utf-8") as handle:
            listing = json.load(handle)
    else:
        output = subprocess.run(
            ["pnpm", "licenses", "list", "--json", "--prod"], check=True, capture_output=True, text=True
        ).stdout
        listing = json.loads(output or "{}")
    bad = []
    count = 0
    for expression, packages in listing.items():
        for package in packages:
            count += 1
            if not satisfied(expression, allowed):
                bad.append(f"{package.get('name')}@{','.join(package.get('versions', []))} ({expression})")
    if bad:
        for item in bad:
            print(f"FAIL CI-02 npm license outside the allowlist: {item}")
        return 1
    print(f"PASS CI-02: {count} production npm packages, every license allowed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
