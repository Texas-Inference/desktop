#!/usr/bin/env python3
"""`pnpm harness:fetch`: downloads the prebuilt ti-agent for this machine from
CI instead of building Goose locally (spec section 8.2).

It computes the content key of the local harness/ files, finds the newest
`ti-agent-<triple>` artifact from a CI run whose commit has the same harness/
tree, downloads it with the GitHub CLI, checks that build-info.json carries the
same key, and places the binary in src-tauri/binaries/ under the name Tauri
expects for externalBin.

Usage: fetch.py [--target TRIPLE] [--repo OWNER/NAME]
Needs `gh` logged in with read access to the repository.
"""

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
REPO_ROOT = os.path.dirname(os.path.dirname(HERE))


def run(*args: str, check: bool = True) -> subprocess.CompletedProcess:
    return subprocess.run(args, cwd=REPO_ROOT, capture_output=True, text=True, check=check)


def host_triple() -> str:
    output = run("rustc", "-vV").stdout
    for line in output.splitlines():
        if line.startswith("host: "):
            return line.split(": ", 1)[1].strip()
    raise SystemExit("could not find the host triple; pass --target")


def same_harness(sha: str) -> bool:
    if run("git", "cat-file", "-e", f"{sha}^{{commit}}", check=False).returncode != 0:
        run("git", "fetch", "-q", "origin", sha, check=False)
    return run("git", "diff", "--quiet", sha, "--", "harness/", check=False).returncode == 0


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--target")
    parser.add_argument("--repo", default="Texas-Inference/texas-inference-desktop")
    args = parser.parse_args()
    if shutil.which("gh") is None:
        print("FAIL: the GitHub CLI (gh) is not installed")
        return 1
    target = args.target or host_triple()
    name = f"ti-agent-{target}"
    key = run(sys.executable, os.path.join(HERE, "harness_key.py")).stdout.strip()
    listing = json.loads(
        run("gh", "api", f"repos/{args.repo}/actions/artifacts?name={name}&per_page=50").stdout
    )
    for artifact in listing.get("artifacts", []):
        if artifact.get("expired"):
            continue
        run_info = artifact.get("workflow_run") or {}
        sha = run_info.get("head_sha")
        if not sha or not same_harness(sha):
            continue
        with tempfile.TemporaryDirectory() as folder:
            result = run(
                "gh", "run", "download", str(run_info["id"]), "--repo", args.repo,
                "--name", name, "--dir", folder, check=False,
            )
            if result.returncode != 0:
                continue
            with open(os.path.join(folder, "build-info.json"), encoding="utf-8") as handle:
                info = json.load(handle)
            if info.get("key") != key:
                continue
            binary = f"ti-agent-{target}" + (".exe" if "windows" in target else "")
            destination = os.path.join(REPO_ROOT, "src-tauri", "binaries", binary)
            if os.path.exists(destination):
                os.remove(destination)
            shutil.copy2(os.path.join(folder, binary), destination)
            os.chmod(destination, 0o755)
            print(f"PASS fetched {binary} (key {key}) from run {run_info['id']}")
            return 0
    print(f"FAIL: no CI artifact {name} with key {key}. Push the harness change and let CI build it,")
    print("or build locally with harness/build.sh (harness/build.ps1 on Windows).")
    return 1


if __name__ == "__main__":
    sys.exit(main())
