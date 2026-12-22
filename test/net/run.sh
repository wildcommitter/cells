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
lab() { # NAME IP
  ip netns add "$1"; ip link add "ct-b$1" type veth peer name eth0 netns "$1"
  ip -n "$1" addr add "$2/16" dev eth0; ip -n "$1" link set eth0 up; ip -n "$1" link set lo up
  "$net" attach-lab "ct-b$1"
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
  counter nd {}
  chain ingress {
    type filter hook ingress device eth0 priority 0;
    ether saddr 02:ce:11:01:00:0a ip saddr != 10.137.1.10 counter name spoofed
    ether saddr 02:ce:11:01:00:0a ip6 saddr fdce:1102:137:1::99 counter name ipv6
    ether saddr 02:ce:11:01:00:0a icmpv6 type nd-neighbor-advert icmpv6 taddr fdce:1102:137:1:ce:11ff:fe01:b counter name nd
    ether saddr 02:ce:11:01:00:0a icmpv6 type nd-router-advert counter name nd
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
P=fdce:1102:137:1; W=$P:ce:11ff:fe01:a; B=$P:ce:11ff:fe01:b
for q in work pers fwd; do in_ $q sysctl -qw net.ipv6.conf.eth0.disable_ipv6=0 net.ipv6.conf.eth0.accept_dad=0 net.ipv6.conf.eth0.router_solicitations=0; done
in_ fwd ip -6 addr add $P::1/64 dev eth0 nodad; in_ work ip -6 addr add $W/64 dev eth0 nodad; in_ pers ip -6 addr add $B/64 dev eth0 nodad
ok "IPv6: work reaches its gateway" p work $P::1
ok "and so does personal" p pers $P::1
no "IPv6: work cannot reach personal" p work $B
in_ fwd nft reset counter netdev seen ipv6 > /dev/null
in_ work ip -6 addr add $P::99/64 dev eth0 nodad; in_ work ping -c1 -W1 -I $P::99 $P::1 > /dev/null 2>&1
no "IPv6: work cannot use another address" arrived ipv6
# Announce personal's address as work's own: the gateway must not believe it.
in_ work python3 -Ic '
import socket,sys
s=socket.socket(socket.AF_INET6,socket.SOCK_RAW,58); s.setsockopt(41,16,255); s.setsockopt(41,18,255); s.bind((sys.argv[1],0)); a=lambda x:socket.inet_pton(10,x)
s.sendto(bytes([136,0,0,0,0x60,0,0,0])+a(sys.argv[2])+bytes([2,1])+bytes.fromhex("02ce1101000a"),(sys.argv[3],0))
s.sendto(bytes([134,0,0,0,64,0,7,8])+bytes(8),(sys.argv[3],0))' $W $B $P::1
no "IPv6: work cannot claim personal's address or act as a router" arrived nd
ok "IPv6: personal is unaffected" p pers $P::1
ok "the host has no address" test -z "$(ip -br addr show | grep -v '^lo' | awk '$3')"
ip addr add 10.137.1.200/24 dev cells-down
no "a stray host address is still unreachable" p work 10.137.1.200
ip addr del 10.137.1.200/24 dev cells-down
# The lab: free inside, closed to everything else.
lab l1 10.138.0.20; lab l2 10.138.0.21
ok "lab qubes reach each other" p l1 10.138.0.21
in_ l1 ip link set eth0 address 02:aa:bb:cc:dd:ee; in_ l1 ip addr add 192.168.77.1/24 dev eth0; in_ l2 ip addr add 192.168.77.2/24 dev eth0
ok "any MAC and any address work in the lab" p l1 192.168.77.2
in_ l1 ip -6 addr add fd01::1/64 dev eth0 nodad; in_ l2 ip -6 addr add fd01::2/64 dev eth0 nodad
ok "and IPv6" p l1 fd01::2
in_ l1 ip addr add 10.137.1.50/24 dev eth0
no "the lab cannot reach the qube network" p l1 10.137.1.11
no "nor its gateway" p l1 10.137.1.1
ip addr add 10.138.0.200/16 dev cells-lab
no "nor the host, even with a stray address" p l1 10.138.0.200
ip addr del 10.138.0.200/16 dev cells-lab
no "a lab port cannot be attached to another bridge" "$net" attach cells-down ct-bl1 02:ce:11:01:00:0c 10.137.1.12 leaf
ok "a lab port detaches" "$net" detach ct-bl1
ok "detach removes the port" "$net" detach ct-work
ok "detach removes its rules" test -z "$(nft list table bridge cells | grep ct-work)"
ok "personal still works" p pers 10.137.1.1
ok "down cleans up" "$net" down
ok "nothing is left" test -z "$(nft list ruleset; ls /sys/class/net | grep -E '^(ct|cells)-')"
exit $fail
