#!/usr/bin/env python3
"""CI-05: check the smoke report written by `texas-inference --smoke`.

Usage: assert_smoke.py REPORT --phase {1,5} [--os {macos,windows,linux}]

Phase 1 (scaffold, no harness): `ui_rendered` is true and `regions` is exactly
the set {sidebar, chat, rightPanel}. The harness fields must be present and
may be null.

Phase 5 (harness landed): phase 1, plus `harness_initialized` is true,
`acp_protocol` is an integer, and `sandboxed` is a boolean that must be true
on macOS.

Prints PASS or FAIL and exits 0 or 1.
"""

import argparse
import json
import sys

REGIONS = ["sidebar", "chat", "rightPanel"]
FIELDS = ["ui_rendered", "regions", "harness_initialized", "acp_protocol", "sandboxed"]


def host_os():
    if sys.platform == "darwin":
        return "macos"
    if sys.platform.startswith("win"):
        return "windows"
    return "linux"


def check(report, phase, os_name):
    """Returns a list of problems. An empty list means the report passes."""
    if not isinstance(report, dict):
        return ["report is not a JSON object"]
    problems = [f"missing field {name}" for name in FIELDS if name not in report]
    if problems:
        return problems

    if report["ui_rendered"] is not True:
        problems.append(f"ui_rendered is {report['ui_rendered']!r}, expected true")
    regions = report["regions"]
    if (
        not isinstance(regions, list)
        or len(regions) != len(REGIONS)
        or sorted(regions) != sorted(REGIONS)
    ):
        problems.append(f"regions is {regions!r}, expected exactly {REGIONS}")

    if phase >= 5:
        if report["harness_initialized"] is not True:
            problems.append(
                f"harness_initialized is {report['harness_initialized']!r}, expected true"
            )
        acp = report["acp_protocol"]
        if not isinstance(acp, int) or isinstance(acp, bool):
            problems.append(f"acp_protocol is {acp!r}, expected an integer")
        sandboxed = report["sandboxed"]
        if not isinstance(sandboxed, bool):
            problems.append(f"sandboxed is {sandboxed!r}, expected a boolean")
        elif os_name == "macos" and sandboxed is not True:
            problems.append("sandboxed is false on macOS, expected true")
    return problems


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("report")
    parser.add_argument("--phase", type=int, choices=[1, 5], required=True)
    parser.add_argument("--os", dest="os_name", choices=["macos", "windows", "linux"])
    args = parser.parse_args(argv)
    os_name = args.os_name or host_os()

    try:
        with open(args.report, encoding="utf-8") as handle:
            report = json.load(handle)
    except (OSError, ValueError) as err:
        print(f"FAIL: cannot read smoke report {args.report}: {err}")
        return 1

    problems = check(report, args.phase, os_name)
    if problems:
        for problem in problems:
            print(f"FAIL: {problem}")
        return 1
    print(f"PASS: smoke report phase {args.phase} ({os_name})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
