#!/usr/bin/env python3
"""Writes a cargo-deny config: the repository deny.toml plus every unexpired
entry of harness/advisories-accepted.toml as an advisory ignore.

An entry without an id, a reason, or a valid expiry date fails. An expired
entry is left out (and reported), so its advisory fails the build again.

Usage: deny_config.py <deny.toml> <advisories-accepted.toml> <out.toml>
"""

import datetime
import json
import sys
import tomllib


def main() -> int:
    if len(sys.argv) != 4:
        print(__doc__, file=sys.stderr)
        return 2
    deny_path, accepted_path, out_path = sys.argv[1:]
    with open(deny_path, encoding="utf-8") as handle:
        deny_text = handle.read()
    deny = tomllib.loads(deny_text)
    if "ignore" in deny.get("advisories", {}):
        print("deny.toml must not set advisories.ignore; use advisories-accepted.toml", file=sys.stderr)
        return 1
    with open(accepted_path, "rb") as handle:
        accepted = tomllib.load(handle).get("accepted", [])

    today = datetime.date.today()
    ignores = []
    for entry in accepted:
        advisory = entry.get("id", "")
        crate = entry.get("crate", "")
        reason = entry.get("reason", "")
        expires = entry.get("expires")
        # A yanked crate has no advisory id, so it is accepted by
        # `crate = "name@version"` (cargo-deny ignores it at that exact version).
        if crate and not advisory:
            name, _, version = crate.partition("@")
            if not name or not version:
                print(f"advisories-accepted.toml: crate {crate!r} must be name@version", file=sys.stderr)
                return 1
            advisory = crate
        if not (advisory.startswith("RUSTSEC-") or crate) or not reason.strip():
            print(f"advisories-accepted.toml: entry {entry!r} needs an id and a reason", file=sys.stderr)
            return 1
        if isinstance(expires, str):
            try:
                expires = datetime.date.fromisoformat(expires)
            except ValueError:
                expires = None
        if not isinstance(expires, datetime.date):
            print(f"advisories-accepted.toml: {advisory} needs an expiry date", file=sys.stderr)
            return 1
        if expires < today:
            print(f"advisory acceptance expired on {expires}: {advisory}")
            continue
        ignores.append({"crate" if crate and advisory == crate else "id": advisory, "reason": reason})

    lines = deny_text.splitlines()
    try:
        index = lines.index("[advisories]")
    except ValueError:
        print("deny.toml has no [advisories] table", file=sys.stderr)
        return 1
    entries = ", ".join(
        "{ %s = %s, reason = %s }"
        % ("crate" if "crate" in item else "id", json.dumps(item.get("crate", item.get("id"))), json.dumps(item["reason"]))
        for item in ignores
    )
    lines.insert(index + 1, f"ignore = [{entries}]")
    with open(out_path, "w", encoding="utf-8") as handle:
        handle.write("\n".join(lines) + "\n")
    tomllib.loads("\n".join(lines))
    return 0


if __name__ == "__main__":
    sys.exit(main())
