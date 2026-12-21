#!/usr/bin/bash
# Root side: wait for the session probe (or give up), then send everything over ttyS1.
for _ in $(seq 60); do [ -e /tmp/out/done ] && break; sleep 1; done
mkdir -p /run/results; cp /tmp/out/* /run/results/ 2>/dev/null
cd /run/results || exit 1
{ getenforce; cat /proc/cmdline; for m in kvm_intel kvm_amd; do cat /sys/module/$m/parameters/nested 2>/dev/null; done; uptime; systemctl --failed --no-legend; } > host.txt
{ ausearch -m avc,user_avc -ts boot 2>/dev/null || journalctl -b -k -g 'avc:' --no-pager; } > avc.txt
ausearch -m seccomp -ts boot > seccomp.txt 2>&1
journalctl -b --no-pager > journal.txt
stty -F /dev/ttyS1 raw 2>/dev/null
tar cz . | base64 > /dev/ttyS1; echo END > /dev/ttyS1; sleep 1
systemctl poweroff --force
