#!/usr/bin/bash
# Root side: wait for the session probe (or give up), then send everything over ttyS1.
for _ in $(seq 240); do [ -e /tmp/out/done ] && break; sleep 1; done
# Checks only root can make: the session user cannot read the system journal.
if journalctl -q -u cellsd -o cat | grep -q "work's default_dispvm personal is not a disposable template"; then
  echo "ok   and cellsd logs why" >> /tmp/out/probe.log; else echo "FAIL and cellsd logs why: no such line" >> /tmp/out/probe.log; fi
mkdir -p /run/results; cp /tmp/out/* /run/results/ 2>/dev/null
cd /run/results || exit 1
{ getenforce; cat /proc/cmdline; for m in kvm_intel kvm_amd; do cat /sys/module/$m/parameters/nested 2>/dev/null; done; uptime; systemctl --failed --no-legend; } > host.txt
{ for d in /sys/bus/pci/devices/*; do [[ $(< $d/class) == 0x02* ]] && echo "NIC ${d##*/} driver=$(basename "$(readlink $d/driver)")"; done
  echo "HOST-ADDRESSES: $(ip -br addr | awk '$1 != "lo" && $3 != "" {print}' | tr '\n' ';')"; echo "HOST-ROUTES: $(ip route; ip -6 route | grep -v '^\(fe80\|::1\|multicast\)')"
  ls -lZ /dev/vfio; journalctl -b --no-pager -o cat -u 'cells-sys@sys-net' | grep -a cells-netinfo; systemctl status --no-pager -n 25 cells-net 'cells-sys@*' cellsd; journalctl -b --no-pager -o cat -u cellsd; } > net.txt 2>&1
{ ausearch -m avc,user_avc -ts boot 2>/dev/null || journalctl -b -k -g 'avc:' --no-pager; } > avc.txt
ausearch -m seccomp -ts boot > seccomp.txt 2>&1
timeout 120 /usr/libexec/secureblue/audit_secureblue.py > audit.txt 2>&1 || echo "audit exit $?" >> audit.txt
# SELinux alone must keep one qube's VMM away from another's disk. This runs as root, so file owners do not matter.
# A copy of cat with crosvm's label stands in for a compromised VMM: it may read its own disk and no other.
# After avc.txt, because the refusals are meant to happen. systemd-run starts it from the same domain as a qube's unit.
fake=/usr/share/cells-test/fake-vmm; d=/var/lib/cells/run; cp /usr/bin/cat $fake; chcon -t cells_crosvm_exec_t $fake
for f in 10 11 rest; do echo secret > $d/mcs-$f; done
for c in 10 11; do chcon system_u:object_r:cells_image_t:s0:c$c $d/mcs-$c; done
vmm() { # vmm NAME CATEGORY FILE WANTED_EXIT   (cat exits 1 when refused; any other number is a broken test)
  systemd-run -q --wait /usr/bin/runcon -t cells_crosvm_t -l "s0:c$2" $fake "$d/mcs-$3"; local got=$?
  if [ $got = "$4" ]; then echo "ok   SELinux: $1"; else echo "FAIL SELinux: $1: exit $got, want $4"; fi >> probe.log; }
vmm "a VMM reads its own disk" 10 10 0
vmm "but not another qube's" 10 11 1
vmm "nor the disk of a qube that is not running" 10 rest 1
rm -f $d/mcs-* $fake
journalctl -b --no-pager > journal.txt
stty -F /dev/ttyS1 raw 2>/dev/null
tar cz . | base64 > /dev/ttyS1; echo END > /dev/ttyS1; sleep 1
systemctl poweroff --force
