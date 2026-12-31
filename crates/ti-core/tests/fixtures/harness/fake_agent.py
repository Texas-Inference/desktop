"""A scripted stand-in for ti-agent (supervisor tests only).

Reads the bootstrap line from fd 3 (Unix) or TI_BOOTSTRAP_HANDLE (Windows),
writes what it saw to the report file, answers ACP initialize, then follows
its mode: "serve" (until stdin closes), "crash" (exit 1 after initialize),
"hang" (ignore stdin EOF and sleep).

Usage: fake_agent.py REPORT MODE
"""

import json
import os
import sys
import time

report_path, mode = sys.argv[1], sys.argv[2]

if os.name == "nt":
    import msvcrt

    fd = msvcrt.open_osfhandle(int(os.environ["TI_BOOTSTRAP_HANDLE"]), os.O_RDONLY)
else:
    fd = 3
with os.fdopen(fd, "r") as pipe:
    line = pipe.readline()
token = json.loads(line)["model_token"]

fd3_open_after = True
if os.name != "nt":
    try:
        os.fstat(3)
    except OSError:
        fd3_open_after = False

with open(report_path, "a", encoding="utf-8") as report:
    report.write(json.dumps({"token": token, "env": dict(os.environ), "fd3_open_after": fd3_open_after, "pid": os.getpid()}) + "\n")

for raw in sys.stdin:
    message = json.loads(raw)
    if message.get("method") == "initialize":
        reply = {"jsonrpc": "2.0", "id": message["id"], "result": {"protocolVersion": 1, "agentCapabilities": {}}}
        sys.stdout.write(json.dumps(reply) + "\n")
        sys.stdout.flush()
        if mode == "crash":
            time.sleep(0.2)
            sys.exit(1)
        if mode == "hang":
            break

if mode == "hang":
    while True:
        time.sleep(1)
