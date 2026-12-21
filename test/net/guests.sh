#!/usr/bin/env bash
# work -> sys-firewall -> sys-net -> internet, as three plain QEMU guests. Rootless, under a minute.
# Tests the guests' own configuration; the host switch and VFIO are tested elsewhere.
# Usage: guests.sh TEMPLATE_DIR KERNEL_APP KERNEL_FIREWALL KERNEL_NET   (images in TEMPLATE_DIR/tpl-NAME/NAME.raw)
set -u
here=$(dirname "$(realpath "$0")"); T=$1; X=$(mktemp -d /tmp/cn.XXXXXX); trap 'kill $(jobs -p) 2>/dev/null; wait 2>/dev/null; [ -z "${KEEP:-}" ] || cp "$X"/*.log "$KEEP"; rm -rf "$X"' EXIT
b64() { base64 -w0; }
vm() { # NAME IMAGE KERNEL KARGS [QEMU ARGS]...
  local n=$1 i=$2 k=$3 a=$4; shift 4
  qemu-system-x86_64 -name "cells-test-$n" -machine q35,accel=kvm -cpu host -smp 2 -m 512 -nodefaults -no-reboot -display none -kernel "$k/bzImage" \
    -append "console=ttyS0 root=/dev/vda1 rw panic=-1 $a" -drive file="$T/tpl-$i/$i.raw",format=raw,if=virtio,snapshot=on \
    -device virtio-rng-pci -serial file:"$X/$n.log" "$@" 2> "$X/$n.err" &
}
cid=$((RANDOM + 10000))
vm net sys-net "$4" "" -netdev user,id=wan -device e1000e,netdev=wan \
  -netdev stream,id=up,server=on,addr.type=unix,addr.path="$X/up" -device virtio-net-pci,netdev=up,mac=02:ce:11:00:00:01
while [ ! -S "$X/up" ]; do sleep 0.1; done
vm firewall sys-firewall "$3" "" -device vhost-vsock-pci,guest-cid=$cid \
  -netdev stream,id=up,server=off,addr.type=unix,addr.path="$X/up" -device virtio-net-pci,netdev=up,mac=02:ce:11:00:00:02 \
  -netdev stream,id=down,server=on,addr.type=unix,addr.path="$X/down" -device virtio-net-pci,netdev=down,mac=02:ce:11:01:00:01
while [ ! -S "$X/down" ]; do sleep 0.1; done
unit=$(printf '[Service]\nExecStart=/bin/bash /run/credentials/@system/probe\n' | b64)
vm work fedora-minimal "$2" "net.ifnames=0 ip=10.137.1.10::10.137.1.1:255.255.255.0:work:eth0:off systemd.wants=probe.service systemd.set_credential_binary=systemd.extra-unit.probe.service:$unit systemd.set_credential_binary=probe:$(grep -v '^#' "$here/work-probe.sh" | b64)" \
  -netdev stream,id=down,server=off,addr.type=unix,addr.path="$X/down" -device virtio-net-pci,netdev=down,mac=02:ce:11:01:00:0a
last() { [ -f "$X/work.log" ] && grep -a 'NET up=' "$X/work.log" | tail -1 | tr -d '\r'; }
policy() { printf '%s\n' "$@" | python3 -Ic 'import socket,sys
s=socket.socket(socket.AF_VSOCK); s.settimeout(5); s.connect((int(sys.argv[1]),5000)); s.sendall(sys.stdin.buffer.read()); s.shutdown(1); print(s.recv(99).decode().strip())' $cid; }
fail=0; check() { if [[ $2 == $3 ]]; then echo "ok   $1"; else echo "FAIL $1: got '$2', want '$3'"; fail=1; fi; }
for _ in $(seq 40); do [ -n "$(last)" ] && break; sleep 0.5; done; sleep 1
first=$(grep -a 'NET dns=' "$X/work.log" | tr -d '\r'); before=$(last)
check "work reaches the internet through both" "$before" "*a=yes b=yes"
check "DNS works, sys-net and sys-firewall are closed to work" "$first" "*dns=yes sysnet53=no firewall22=no*"
check "the host can set rules" "$(policy 'ip saddr 10.137.1.10 ip daddr 1.1.1.1 drop')" ok; sleep 5
after=$(last); check "a new block applies at once, only to its target" "$after" "*a=no b=yes"
check "a broken rule is refused" "$(policy 'ip saddr nonsense')" failed; sleep 4
check "and leaves the old rules in place" "$(last)" "*a=no b=yes"
check "rules can be cleared" "$(policy '')" ok; sleep 3; end=$(last); check "work is back online" "$end" "*a=yes b=yes"
up() { sed 's/.*up=\([0-9]*\).*/\1/' <<< "$1"; }
check "work was never restarted" "$([ "$(up "$end")" -gt "$(up "$before")" ] && echo yes)" yes
[ $fail = 0 ] || for n in net firewall work; do echo "--- $n"; cat "$X/$n.err"; sed 's/\x1b\[[0-9;?]*[a-zA-Z]//g' "$X/$n.log" | grep -aE 'FAILED|rror|NET ' | tail -8 | cut -c1-200; done
exit $fail
