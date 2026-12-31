#!/usr/bin/env bash
# Runner probe for the Linux egress proof (spec section 11.2 steps 1 to 3).
#
# Builds two network namespaces joined by a veth pair: `ti-egress`, whose
# default routes (IPv4 and IPv6) point at `ti-sink`, and `ti-sink`, where every
# TCP connection is redirected to sink.py and every UDP datagram is logged by
# NFLOG and dropped. `ti-egress` resolves names only through the sink.
#
# Stray run: curl to documentation addresses and a DNS lookup inside
# `ti-egress` must each show up at the sink. Quiet run: after the counters are
# reset, with no stray call, the sink must log 0 attempts. Both must hold.
#
# Needs root. TI_PROBE_SKIP_SINK=1 skips starting sink.py (a break: the probe
# must then fail). TI_PROBE_IPV6=0 drops the IPv6 half, only for local hosts
# whose kernel has IPv6 disabled. CI always runs with IPv6.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
SINK_PORT=9999
WORK="$(mktemp -d)"
SINK_LOG="$WORK/sink.log"
SINK_PID=""
IPV6="${TI_PROBE_IPV6:-1}"
CHECK_ARGS=()
if [ "$IPV6" = "0" ]; then
  echo "probe: WARNING: TI_PROBE_IPV6=0, IPv6 is not probed (local use only)"
  CHECK_ARGS+=(--no-ipv6)
fi

if [ "$(id -u)" -ne 0 ]; then
  echo "FAIL: probe-netns.sh needs root"
  exit 1
fi

cleanup() {
  # sink.py writes its own pid to the ready file. `ip netns exec` may fork, so
  # killing only `$!` can leave the sink running and holding the output pipe.
  if [ -s "$WORK/ready" ]; then kill "$(cat "$WORK/ready")" 2>/dev/null || true; fi
  if [ -n "$SINK_PID" ]; then kill "$SINK_PID" 2>/dev/null || true; wait "$SINK_PID" 2>/dev/null || true; fi
  ip netns del ti-egress 2>/dev/null || true
  ip netns del ti-sink 2>/dev/null || true
  rm -rf /etc/netns/ti-egress "$WORK"
}
trap cleanup EXIT
cleanup_quiet() { ip netns del ti-egress 2>/dev/null || true; ip netns del ti-sink 2>/dev/null || true; }
cleanup_quiet

in_egress() { ip netns exec ti-egress "$@"; }
in_sink() { ip netns exec ti-sink "$@"; }

# Step 1: namespaces, veth pair, addresses, default routes.
ip netns add ti-egress
ip netns add ti-sink
in_egress ip link set lo up
in_sink ip link set lo up
ip link add veth-h netns ti-egress type veth peer name veth-s netns ti-sink
in_egress ip addr add 10.200.0.2/30 dev veth-h
in_sink ip addr add 10.200.0.1/30 dev veth-s
if [ "$IPV6" != "0" ]; then
  in_egress ip -6 addr add fd00:200::2/64 dev veth-h nodad
  in_sink ip -6 addr add fd00:200::1/64 dev veth-s nodad
fi
in_egress ip link set veth-h up
in_sink ip link set veth-s up
in_egress ip route add default via 10.200.0.1
if [ "$IPV6" != "0" ]; then in_egress ip -6 route add default via fd00:200::1; fi

# Step 2: the sink's rules. TCP to any address and port goes to sink.py. UDP is
# logged (DNS on its own counter) and dropped.
IPTS=(iptables)
if [ "$IPV6" != "0" ]; then IPTS+=(ip6tables); fi
for ipt in "${IPTS[@]}"; do
  in_sink "$ipt" -t nat -A PREROUTING -i veth-s -p tcp -j REDIRECT --to-ports "$SINK_PORT"
  in_sink "$ipt" -t raw -A PREROUTING -i veth-s -p udp --dport 53 \
    -m comment --comment ti-sink-udp53 -j NFLOG --nflog-group 5 --nflog-prefix ti-sink-udp53
  in_sink "$ipt" -t raw -A PREROUTING -i veth-s -p udp \
    -m comment --comment ti-sink-udp -j NFLOG --nflog-group 5 --nflog-prefix ti-sink-udp
  in_sink "$ipt" -t raw -A PREROUTING -i veth-s -p udp -j DROP
done

# Step 3: the sink is the only nameserver of ti-egress.
mkdir -p /etc/netns/ti-egress
echo "nameserver 10.200.0.1" >/etc/netns/ti-egress/resolv.conf

if [ "${TI_PROBE_SKIP_SINK:-0}" = "1" ]; then
  echo "probe: TI_PROBE_SKIP_SINK=1, not starting sink.py"
else
  in_sink python3 "$HERE/sink.py" serve --log "$SINK_LOG" --port "$SINK_PORT" \
    --ready "$WORK/ready" "${CHECK_ARGS[@]}" &
  SINK_PID=$!
  for _ in $(seq 1 50); do
    [ -s "$WORK/ready" ] && break
    sleep 0.1
  done
  if [ ! -s "$WORK/ready" ]; then
    echo "FAIL: sink.py did not start"
    exit 1
  fi
fi

# Stray run. Each call is expected to fail. What matters is the sink's log.
in_egress curl --noproxy '*' -sS -m 3 -o /dev/null http://198.51.100.7/ || true
if [ "$IPV6" != "0" ]; then
  in_egress curl --noproxy '*' -sS -m 3 -o /dev/null 'http://[2001:db8::7]/' || true
fi
# Hide systemd-resolved and D-Bus (Unix sockets ignore network namespaces), so
# the lookup can only go out as DNS packets.
# shellcheck disable=SC2016 # expands inside the inner shell
in_egress unshare --mount sh -c '
  if [ -d /run/systemd/resolve ]; then
    mount -t tmpfs tmpfs /run/systemd/resolve
    # On hosts where /etc/resolv.conf links into /run/systemd/resolve (GitHub
    # runners), the tmpfs also hides the resolv.conf that ip netns exec bound
    # there, so glibc would fall back to 127.0.0.1. Point it at the sink again.
    for f in stub-resolv.conf resolv.conf; do
      echo "nameserver 10.200.0.1" >/run/systemd/resolve/$f
    done
  fi
  if [ -e /run/dbus/system_bus_socket ]; then mount --bind /dev/null /run/dbus/system_bus_socket; fi
  timeout 10 getent hosts example.com
' || true
sleep 0.5

stray_ok=0
in_sink python3 "$HERE/sink.py" check --log "$SINK_LOG" --expect stray "${CHECK_ARGS[@]}" || stray_ok=1

# Quiet run: reset the counters, make no call, expect 0.
: >"$SINK_LOG"
for ipt in "${IPTS[@]}"; do
  in_sink "$ipt" -t raw -Z
  in_sink "$ipt" -t nat -Z
done
sleep 2
quiet_ok=0
in_sink python3 "$HERE/sink.py" check --log "$SINK_LOG" --expect none "${CHECK_ARGS[@]}" || quiet_ok=1

if [ "$stray_ok" -ne 0 ] || [ "$quiet_ok" -ne 0 ]; then
  echo "FAIL: probe-netns"
  exit 1
fi
echo "PASS: probe-netns (stray attempts reached the sink, quiet run logged 0)"
