#!/usr/bin/env bash
# Host switch rules, tested with network namespaces standing in for qubes. Rootless, seconds,
# and invisible outside its own namespace. Needs ip, bridge, nft, ping, python3.
set -u
if [ "${1:-}" != inside ]; then exec unshare -Urnm --mount-proc --fork -p "$0" inside; fi
mount -t tmpfs tmpfs /run; mkdir -p /run/netns; mount -t sysfs sysfs /sys
net=$(dirname "$(realpath "$0")")/../../host/rootfs/usr/libexec/cells/net
fail=0
ok() { local d=$1; shift; if "$@" > /dev/null 2>&1; then echo "ok   $d"; else echo "FAIL $d"; fail=1; fi; }
no() { local d=$1; shift; if "$@" > /dev/null 2>&1; then echo "FAIL $d"; fail=1; else echo "ok   $d"; fi; }
qube() { # NAME BRIDGE MAC IP ROLE
  ip netns add "$1"; ip link add "ct-$1" type veth peer name eth0 netns "$1"
  ip -n "$1" link set eth0 address "$3"; ip -n "$1" addr add "$4/24" dev eth0; ip -n "$1" link set eth0 up; ip -n "$1" link set lo up
  "$net" attach "$2" "ct-$1" "$3" "$4" "$5"
}
in_() { ip netns exec "$@"; }
p() { in_ "$1" ping -c1 -W1 "$2"; }
"$net" up || exit 1
qube net cells-up 02:ce:11:00:00:01 10.137.0.1 gateway
qube fwu cells-up 02:ce:11:00:00:02 10.137.0.2 gateway
qube fwd cells-down 02:ce:11:01:00:01 10.137.1.1 gateway
qube work cells-down 02:ce:11:01:00:0a 10.137.1.10 leaf
qube pers cells-down 02:ce:11:01:00:0b 10.137.1.11 leaf
# Count what arrives at sys-firewall: a missing reply does not prove a frame was dropped.
in_ fwd nft -f - <<'NFT'
table netdev seen {
  counter spoofed {}
  counter ipv6 {}
  chain ingress {
    type filter hook ingress device eth0 priority 0;
    ether saddr 02:ce:11:01:00:0a ip saddr != 10.137.1.10 counter name spoofed
    ether saddr 02:ce:11:01:00:0a ether type ip6 counter name ipv6
  }
}
NFT
arrived() { in_ fwd nft list counter netdev seen "$1" | grep -qv 'packets 0' && ! in_ fwd nft list counter netdev seen "$1" | grep -q 'packets 0 '; }
in_ work ip neigh replace 10.137.1.1 lladdr 02:ce:11:01:00:01 dev eth0
ok "sys-firewall reaches sys-net" p fwu 10.137.0.1
ok "work reaches its gateway" p work 10.137.1.1
ok "personal reaches its gateway" p pers 10.137.1.1
no "work cannot reach personal" p work 10.137.1.11
no "work cannot reach the other bridge" p work 10.137.0.1
in_ work ip addr add 10.137.1.99/24 dev eth0
no "work cannot use another address" in_ work ping -c1 -W1 -I 10.137.1.99 10.137.1.1
in_ work ip addr add 10.137.1.11/32 dev eth0
in_ work ping -c1 -W1 -I 10.137.1.11 10.137.1.1 > /dev/null 2>&1
no "work cannot use personal's address" arrived spoofed
in_ work ip addr del 10.137.1.11/32 dev eth0
in_ work ip link set eth0 address 02:ce:11:01:00:0b; in_ work ip neigh flush all
no "work cannot use personal's MAC" p work 10.137.1.1
ok "personal is unaffected" p pers 10.137.1.1
in_ work ip link set eth0 address 02:ce:11:01:00:0a; in_ work ip neigh flush all
ok "work recovers with its own MAC" p work 10.137.1.1
in_ work ip -6 addr add fd00::a/64 dev eth0 nodad; in_ fwd ip -6 addr add fd00::1/64 dev eth0 nodad
in_ work ip neigh replace fd00::1 lladdr 02:ce:11:01:00:01 dev eth0
no "IPv6 gets no reply" p work fd00::1
no "IPv6 is not switched" arrived ipv6
ok "the host has no address" test -z "$(ip -br addr show | grep -v '^lo' | awk '$3')"
ip addr add 10.137.1.200/24 dev cells-down
no "a stray host address is still unreachable" p work 10.137.1.200
ip addr del 10.137.1.200/24 dev cells-down
ok "detach removes the port" "$net" detach ct-work
ok "detach removes its rules" test -z "$(nft list table bridge cells | grep ct-work)"
ok "personal still works" p pers 10.137.1.1
ok "down cleans up" "$net" down
ok "nothing is left" test -z "$(nft list ruleset; ls /sys/class/net | grep -E '^(ct|cells)-')"
exit $fail
