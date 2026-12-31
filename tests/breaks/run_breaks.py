#!/usr/bin/env python3
"""Runs every deliberate break in tests/breaks/*.toml (spec 12).

For each break, the named test must pass without TI_BREAK and must run and
fail with TI_BREAK=<id>. Prints PASS or FAIL per break and exits 1 if any
break does not behave. A break marked `needs_agent` drives the real ti-agent
(the IT suite) and runs only when TI_AGENT_BIN names one, else it prints
SKIP. A break with `platform` runs only on that OS. Usage: run_breaks.py [id ...]
"""

from __future__ import annotations

from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import re
import shlex
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[2]
BREAKS = Path(__file__).resolve().parent

BinaryMap = dict[tuple[str, str, str | None], Path]


def load(ids: list[str]) -> list[dict]:
    items = []
    for path in sorted(BREAKS.glob("*.toml")):
        data = tomllib.loads(path.read_text(encoding="utf-8"))
        if ids and data["id"] not in ids:
            continue
        items.append(data)
    return items


def build_and_discover(cargo_cmd: list[str], binaries: BinaryMap) -> bool:
    """Builds test targets with --no-run and records compiled test executables."""
    cmd = [*cargo_cmd, "--message-format=json-render-diagnostics"]
    proc = subprocess.run(
        cmd,
        cwd=ROOT,
        stdout=subprocess.PIPE,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        return False

    manifest_pkg_cache: dict[str, str] = {}
    for line in proc.stdout.splitlines():
        line = line.strip()
        if not line.startswith("{"):
            continue
        try:
            msg = json.loads(line)
        except json.JSONDecodeError:
            continue
        if msg.get("reason") != "compiler-artifact":
            continue
        if msg.get("profile", {}).get("test") is not True:
            continue
        exe = msg.get("executable")
        if not exe:
            continue
        manifest_path = msg.get("manifest_path")
        if not manifest_path:
            continue
        pkg = manifest_pkg_cache.get(manifest_path)
        if pkg is None:
            try:
                manifest = tomllib.loads(Path(manifest_path).read_text(encoding="utf-8"))
                pkg = manifest.get("package", {}).get("name", "")
            except (OSError, tomllib.TOMLDecodeError):
                pkg = ""
            manifest_pkg_cache[manifest_path] = pkg
        if not pkg:
            continue
        target = msg.get("target", {})
        kinds = target.get("kind", [])
        target_name = target.get("name")
        if "lib" in kinds:
            binaries[(pkg, "lib", None)] = Path(exe)
        if "test" in kinds and target_name:
            binaries[(pkg, "test", target_name)] = Path(exe)
    return True


def resolve_command(command: str, binaries: BinaryMap) -> list[str]:
    """Resolves standard cargo test break commands directly to compiled binaries.

    Falls back to the original cargo command if any unexpected cargo flags are
    present or if the compiled executable was not discovered.
    """
    tokens = shlex.split(command)
    if "--" not in tokens:
        return tokens
    sep = tokens.index("--")
    cargo_args = tokens[:sep]
    test_args = tokens[sep + 1 :]
    if cargo_args[:2] != ["cargo", "test"]:
        return tokens

    pkg: str | None = None
    kind: str | None = None
    target: str | None = None
    features: str | None = None
    i = 2
    while i < len(cargo_args):
        arg = cargo_args[i]
        if arg == "-p" and i + 1 < len(cargo_args):
            pkg = cargo_args[i + 1]
            i += 2
        elif arg == "--features" and i + 1 < len(cargo_args):
            features = cargo_args[i + 1]
            i += 2
        elif arg == "--lib":
            kind = "lib"
            target = None
            i += 1
        elif arg == "--test" and i + 1 < len(cargo_args):
            kind = "test"
            target = cargo_args[i + 1]
            i += 2
        else:
            # Unexpected cargo flag: preserve exact cargo invocation.
            return tokens

    if not pkg or not kind or features != "breaks":
        return tokens
    binary = binaries.get((pkg, kind, target))
    if binary is None:
        return tokens
    return [str(binary), *test_args]


def run(cmd: list[str], break_id: str | None, timeout: int) -> tuple[int, str]:
    env = dict(os.environ)
    env.pop("TI_BREAK", None)
    if break_id:
        env["TI_BREAK"] = break_id
    try:
        proc = subprocess.run(
            cmd,
            cwd=ROOT,
            env=env,
            capture_output=True,
            text=True,
            check=False,
            timeout=timeout,
        )
    except subprocess.TimeoutExpired as exc:
        out = (exc.stdout or "") + (exc.stderr or "")
        return -1, f"timed out after {timeout}s\n{out}"
    return proc.returncode, proc.stdout + proc.stderr


def ran_one_test(output: str) -> bool:
    return re.search(r"^running 1 test$", output, re.MULTILINE) is not None


def tail(output: str, lines: int = 40) -> str:
    return "\n".join("    " + line for line in output.splitlines()[-lines:])


def check(item: dict, binaries: BinaryMap) -> tuple[bool, str]:
    cmd = resolve_command(item["command"], binaries)
    timeout = 180 if item.get("needs_agent") else 60
    code, out = run(cmd, None, timeout)
    if code == -1:
        return False, "test timed out without the break\n" + tail(out)
    if code != 0 or not ran_one_test(out):
        return False, "test does not pass (or did not run) without the break\n" + tail(out)
    code, out = run(cmd, item["id"], timeout)
    if code == -1:
        return False, "test timed out with the break\n" + tail(out)
    if not ran_one_test(out):
        return False, "test did not run with the break (compile error?)\n" + tail(out)
    if code == 0:
        return False, "test still passes with the break"
    return True, "test fails with the break"


def skip_reason(item: dict) -> str | None:
    platform = item.get("platform")
    if platform and not sys.platform.startswith({"windows": "win", "macos": "darwin", "linux": "linux"}[platform]):
        return f"runs on {platform} only"
    if item.get("needs_agent") and not os.environ.get("TI_AGENT_BIN"):
        return "needs TI_AGENT_BIN (the IT suite)"
    return None


def main(argv: list[str]) -> int:
    items = load(argv)
    if not items:
        print("FAIL: no breaks found")
        return 1
    binaries: BinaryMap = {}
    if not build_and_discover(
        [
            "cargo",
            "test",
            "-p",
            "ti-core",
            "-p",
            "ti-pathguard",
            "--features",
            "ti-core/breaks,ti-pathguard/breaks",
            "--lib",
            "--no-run",
        ],
        binaries,
    ):
        print("FAIL: the breaks build does not compile")
        return 1
    if any(item.get("needs_agent") for item in items) and os.environ.get("TI_AGENT_BIN"):
        if not build_and_discover(
            [
                "cargo",
                "test",
                "-p",
                "ti-testhost",
                "--features",
                "breaks",
                "--test",
                "it",
                "--no-run",
            ],
            binaries,
        ):
            print("FAIL: the IT breaks build does not compile")
            return 1

    results: dict[str, tuple[str, str]] = {}
    unit_items: list[dict] = []
    agent_items: list[dict] = []
    for item in items:
        reason = skip_reason(item)
        if reason:
            results[item["id"]] = ("SKIP", reason)
        elif item.get("needs_agent"):
            agent_items.append(item)
        else:
            unit_items.append(item)

    if unit_items:
        workers = min(8, os.cpu_count() or 4)
        with ThreadPoolExecutor(max_workers=workers) as pool:
            futures = {
                pool.submit(check, item, binaries): item["id"] for item in unit_items
            }
            for fut, break_id in futures.items():
                ok, why = fut.result()
                results[break_id] = ("PASS" if ok else "FAIL", why)

    if agent_items:
        agent_workers = max(1, int(os.environ.get("TI_AGENT_BREAK_WORKERS", "3")))
        with ThreadPoolExecutor(max_workers=agent_workers) as pool:
            futures = {
                pool.submit(check, item, binaries): item["id"] for item in agent_items
            }
            for fut, break_id in futures.items():
                ok, why = fut.result()
                results[break_id] = ("PASS" if ok else "FAIL", why)

    failed = 0
    skipped = 0
    for item in items:
        status, why = results[item["id"]]
        if status == "SKIP":
            skipped += 1
        elif status == "FAIL":
            failed += 1
        print(f"{status} {item['id']} ({item['spec']}): {why}")

    ran = len(items) - skipped
    print(f"{'PASS' if failed == 0 else 'FAIL'}: {ran - failed} of {ran} breaks behave ({skipped} skipped)")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
