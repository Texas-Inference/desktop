#!/usr/bin/env python3
"""Starts ti-agent the way the core does and times the answer to ACP
`initialize` (spec section 8.2 step 6).

The model token goes over the bootstrap pipe: fd 3 on Unix, or the handle named
by TI_BOOTSTRAP_HANDLE on Windows. The child gets an empty environment plus a
temporary GOOSE_PATH_ROOT.

Usage: acp_init_time.py <ti-agent> [--json OUT]
Exits 1 when ti-agent does not answer initialize within 60 s.
"""

import json
import os
import subprocess
import sys
import tempfile
import threading
import time

INITIALIZE = {
    "jsonrpc": "2.0",
    "id": 1,
    "method": "initialize",
    "params": {
        "protocolVersion": 1,
        "clientCapabilities": {"fs": {"readTextFile": False, "writeTextFile": False}, "terminal": False},
        "clientInfo": {"name": "texas-inference-harness-check", "version": "0"},
    },
}


def spawn(binary: str, root: str) -> subprocess.Popen:
    env = {"GOOSE_PATH_ROOT": root, "GOOSE_DISABLE_KEYRING": "1", "HOME": root}
    for name in ("SYSTEMROOT", "SystemRoot", "TEMP", "TMP", "USERPROFILE"):
        if name in os.environ:
            env[name] = os.environ[name]
    read_end, write_end = os.pipe()
    if os.name == "nt":
        import msvcrt

        handle = msvcrt.get_osfhandle(read_end)
        os.set_handle_inheritable(handle, True)
        env["TI_BOOTSTRAP_HANDLE"] = str(handle)
        startupinfo = subprocess.STARTUPINFO()
        startupinfo.lpAttributeList = {"handle_list": [handle]}
        child = subprocess.Popen(
            [binary],
            cwd=root,
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            startupinfo=startupinfo,
            close_fds=True,
        )
    else:

        def to_fd3() -> None:
            os.dup2(read_end, 3)

        child = subprocess.Popen(
            [binary],
            cwd=root,
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            pass_fds=(read_end,),
            preexec_fn=to_fd3,
        )
    os.close(read_end)
    os.write(write_end, b'{"model_token": "harness-check-token"}\n')
    os.close(write_end)
    return child


def main() -> int:
    if len(sys.argv) not in (2, 4):
        print(__doc__, file=sys.stderr)
        return 2
    binary = os.path.abspath(sys.argv[1])
    with tempfile.TemporaryDirectory() as root:
        started = time.monotonic()
        child = spawn(binary, root)
        answer: dict = {}

        def read() -> None:
            assert child.stdout is not None
            for line in child.stdout:
                try:
                    message = json.loads(line)
                except json.JSONDecodeError:
                    continue
                if message.get("id") == 1:
                    answer.update(message)
                    return

        reader = threading.Thread(target=read, daemon=True)
        reader.start()
        assert child.stdin is not None
        child.stdin.write((json.dumps(INITIALIZE) + "\n").encode())
        child.stdin.flush()
        reader.join(60)
        elapsed_ms = round((time.monotonic() - started) * 1000)
        child.stdin.close()
        try:
            child.wait(10)
        except subprocess.TimeoutExpired:
            child.kill()
        stderr = child.stderr.read().decode(errors="replace") if child.stderr else ""
    result = answer.get("result", {})
    protocol = result.get("protocolVersion")
    if protocol != 1:
        print(f"FAIL initialize: no protocolVersion 1 answer in 60 s. stderr: {stderr[-2000:]}")
        return 1
    report = {"initialize_ms": elapsed_ms, "protocol_version": protocol}
    print(f"PASS initialize answered in {elapsed_ms} ms")
    if len(sys.argv) == 4 and sys.argv[2] == "--json":
        with open(sys.argv[3], "w", encoding="utf-8") as handle:
            json.dump(report, handle)
    return 0


if __name__ == "__main__":
    sys.exit(main())
