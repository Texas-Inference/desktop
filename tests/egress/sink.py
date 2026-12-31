#!/usr/bin/env python3
"""Deny-all logging sink for the Linux egress probe (spec section 11.2).

Runs inside the `ti-sink` network namespace. `probe-netns.sh` installs the
rules: a nat PREROUTING REDIRECT sends every TCP connection that arrives on
`veth-s` to this listener, and raw PREROUTING NFLOG rules log every UDP
datagram (DNS on port 53 counted on its own) before a DROP.

Subcommands:
  serve --log FILE --port N --ready FILE [--no-ipv6]
      Write this process id to the ready file, accept TCP on IPv4 and IPv6, append one JSON line per connection with the
      source and the original destination, then reset the connection.
  count --log FILE
      Print the attempt counts as JSON: TCP from the log, UDP from the NFLOG
      rule counters.
  check --log FILE --expect {stray,none} [--no-ipv6]
      stray: at least one IPv4 TCP, one IPv6 TCP, and one UDP 53 attempt
      (no IPv6 TCP with --no-ipv6).
      none: zero attempts of any kind. Prints PASS or FAIL, exits 0 or 1.
"""

import argparse
import json
import os
import re
import selectors
import socket
import struct
import subprocess
import sys
from pathlib import Path

SO_ORIGINAL_DST = 80  # linux/netfilter_ipv4.h, also IP6T_SO_ORIGINAL_DST at SOL_IPV6
UDP_RULES = {"udp53": "ti-sink-udp53", "udp": "ti-sink-udp"}


def original_dst(conn, family):
    """Destination the client asked for, before the REDIRECT rewrote it."""
    try:
        if family == socket.AF_INET:
            raw = conn.getsockopt(socket.SOL_IP, SO_ORIGINAL_DST, 16)
            port, addr = struct.unpack_from("!2xH4s", raw)
            return socket.inet_ntop(socket.AF_INET, addr), port
        raw = conn.getsockopt(socket.IPPROTO_IPV6, SO_ORIGINAL_DST, 28)
        port = struct.unpack_from("!2xH", raw)[0]
        return socket.inet_ntop(socket.AF_INET6, raw[8:24]), port
    except OSError:
        return None, None


def listener(family, port):
    sock = socket.socket(family, socket.SOCK_STREAM)
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    if family == socket.AF_INET6:
        sock.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
        sock.bind(("::", port))
    else:
        sock.bind(("0.0.0.0", port))
    sock.listen(64)
    sock.setblocking(False)
    return sock


def serve(args):
    sel = selectors.DefaultSelector()
    families = (socket.AF_INET,) if args.no_ipv6 else (socket.AF_INET, socket.AF_INET6)
    for family in families:
        sel.register(listener(family, args.port), selectors.EVENT_READ, family)
    # The probe kills this pid: `ip netns exec` may fork, so `$!` is not the sink.
    Path(args.ready).write_text(f"{os.getpid()}\n")
    with open(args.log, "a", buffering=1, encoding="utf-8") as log:
        while True:
            for key, _ in sel.select():
                try:
                    conn, src = key.fileobj.accept()
                except BlockingIOError:
                    continue
                family = key.data
                dst, dport = original_dst(conn, family)
                entry = {
                    "proto": "tcp",
                    "family": "ipv4" if family == socket.AF_INET else "ipv6",
                    "src": src[0],
                    "dst": dst,
                    "port": dport,
                }
                log.write(json.dumps(entry) + "\n")
                print(f"sink: denied {entry}", file=sys.stderr, flush=True)
                # Linger 0 makes close send a RST: the connection is refused.
                conn.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
                conn.close()


def rule_packets(save_tool, comment):
    """Packet counter of the raw table rules tagged with `comment`."""
    out = subprocess.run(
        [save_tool, "-c", "-t", "raw"], capture_output=True, text=True, check=True
    ).stdout
    pattern = re.compile(r'^\[(\d+):\d+\] .*--comment "?' + re.escape(comment) + r'"?(\s|$)')
    return sum(int(m.group(1)) for m in map(pattern.match, out.splitlines()) if m)


def counts(log_path, ipv6=True):
    result = {"tcp_ipv4": 0, "tcp_ipv6": 0, "udp53": 0, "udp": 0}
    path = Path(log_path)
    if path.exists():
        for line in path.read_text(encoding="utf-8").splitlines():
            if line.strip():
                entry = json.loads(line)
                result[f"tcp_{entry['family']}"] += 1
    for key, comment in UDP_RULES.items():
        for tool in ("iptables-save", "ip6tables-save") if ipv6 else ("iptables-save",):
            result[key] += rule_packets(tool, comment)
    result["total"] = result["tcp_ipv4"] + result["tcp_ipv6"] + result["udp"]
    return result


def check(args):
    found = counts(args.log, ipv6=not args.no_ipv6)
    print(f"sink counts: {json.dumps(found)}")
    if args.expect == "stray":
        wanted = ("tcp_ipv4", "udp53") if args.no_ipv6 else ("tcp_ipv4", "tcp_ipv6", "udp53")
        missing = [k for k in wanted if found[k] < 1]
        if missing:
            print(f"FAIL: the sink logged no attempt for {', '.join(missing)}")
            return 1
        print(f"PASS: the sink logged stray attempts for {', '.join(wanted)}")
        return 0
    if found["total"] != 0 or found["udp53"] != 0:
        print("FAIL: the sink logged attempts during the quiet run")
        return 1
    print("PASS: the sink logged 0 attempts during the quiet run")
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(description="Deny-all logging sink")
    sub = parser.add_subparsers(dest="cmd", required=True)
    p_serve = sub.add_parser("serve")
    p_serve.add_argument("--log", required=True)
    p_serve.add_argument("--port", type=int, required=True)
    p_serve.add_argument("--ready", required=True)
    p_serve.add_argument("--no-ipv6", action="store_true", help="local hosts without IPv6 only")
    p_count = sub.add_parser("count")
    p_count.add_argument("--log", required=True)
    p_check = sub.add_parser("check")
    p_check.add_argument("--log", required=True)
    p_check.add_argument("--expect", choices=["stray", "none"], required=True)
    p_check.add_argument(
        "--no-ipv6", action="store_true", help="local hosts without IPv6 only"
    )
    args = parser.parse_args(argv)
    if args.cmd == "serve":
        serve(args)
        return 0
    if args.cmd == "count":
        print(json.dumps(counts(args.log)))
        return 0
    return check(args)


if __name__ == "__main__":
    sys.exit(main())
