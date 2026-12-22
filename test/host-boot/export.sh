#!/usr/bin/bash
# Root side: wait for the session probe (or give up), then send everything over ttyS1.
for _ in $(seq 380); do [ -e /tmp/out/done ] && break; sleep 1; done
# Checks only root can make: the session user cannot read the system journal.
if journalctl -q -u cellsd -o cat | grep -q "work's default_dispvm personal is not a disposable template"; then
  echo "ok   and cellsd logs why" >> /tmp/out/probe.log; else echo "FAIL and cellsd logs why: no such line" >> /tmp/out/probe.log; fi
# Per-qube categories: work's VMM (s0:c10) may open its own disk, and SELinux refuses it personal's (s0:c11).
vm=system_u:system_r:cells_crosvm_t:s0:c10; own=$(stat -c %C /var/lib/cells/private/work.img); other=$(stat -c %C /var/lib/cells/private/personal.img)
check() { if [ "$2" = "$3" ]; then echo "ok   $1" >> /tmp/out/probe.log; else echo "FAIL $1: got '$2', want '$3'" >> /tmp/out/probe.log; fi; }
check "each qube's disk carries its category" "${own##*:} ${other##*:}" "c10 c11"
# Asks the loaded policy, as compute_av does; unlike selinux_check_access this logs no denial.
allowed() { local c b a; c=$(< /sys/fs/selinux/class/$3/index); b=$(( 1 << ($(< /sys/fs/selinux/class/$3/perms/$4) - 1) ))
  exec 3<>/sys/fs/selinux/access; printf '%s %s %s %x' "$1" "$2" "$c" "$b" >&3; read -r a _ <&3; exec 3>&-
  if (( 0x$a & b )); then echo yes; else echo no; fi; }
check "its VMM may open it" "$(allowed "$vm" "$own" file write)" yes
check "but SELinux refuses it another qube's" "$(allowed "$vm" "$other" file read)" no
mkdir -p /run/results; cp /tmp/out/* /run/results/ 2>/dev/null
cd /run/results || exit 1
{ getenforce; cat /proc/cmdline; for m in kvm_intel kvm_amd; do cat /sys/module/$m/parameters/nested 2>/dev/null; done; uptime; systemctl --failed --no-legend; } > host.txt
{ for d in /sys/bus/pci/devices/*; do [[ $(< $d/class) == 0x02* ]] && echo "NIC ${d##*/} driver=$(basename "$(readlink $d/driver)")"; done
  echo "HOST-ADDRESSES: $(ip -br addr | awk '$1 != "lo" && $3 != "" {print}' | tr '\n' ';')"; echo "HOST-ROUTES: $(ip route; ip -6 route | grep -v '^\(fe80\|::1\|multicast\)')"
  ls -lZ /dev/vfio; journalctl -b --no-pager -o cat -u 'cells-sys@sys-net' | grep -a cells-netinfo; systemctl status --no-pager -n 25 cells-net 'cells-sys@*' cellsd; journalctl -b --no-pager -o cat -u cellsd; } > net.txt 2>&1
{ ausearch -m avc,user_avc -ts boot 2>/dev/null || journalctl -b -k -g 'avc:' --no-pager; } > avc.txt
ausearch -m seccomp -ts boot > seccomp.txt 2>&1
timeout 120 /usr/libexec/secureblue/audit_secureblue.py > audit.txt 2>&1 || echo "audit exit $?" >> audit.txt
journalctl -b --no-pager > journal.txt
stty -F /dev/ttyS1 raw 2>/dev/null
tar cz . | base64 > /dev/ttyS1; echo END > /dev/ttyS1; sleep 1
systemctl poweroff --force
