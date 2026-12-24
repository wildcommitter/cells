#!/usr/bin/bash
# Root side: wait for the session probe (or give up), then send everything over ttyS1.
for _ in $(seq 380); do [ -e /tmp/out/done ] && break; sleep 1; done
# Checks only root can make: the session user cannot read the system journal.
if journalctl -q -u cellsd -o cat | grep -q "work's default_dispvm personal is not a disposable template"; then
  echo "ok   and cellsd logs why" >> /tmp/out/probe.log; else echo "FAIL and cellsd logs why: no such line" >> /tmp/out/probe.log; fi
# Network qubes: sys-net's cards and sys-usb's controllers carry their qube's category, and sys-usb's VMM may not
# open sys-net's card. A VFIO group opens only once, so the policy is asked instead of trying.
# Asks the loaded policy, as compute_av does; unlike selinux_check_access this logs no denial.
allowed() { local c b a; c=$(< /sys/fs/selinux/class/$3/index); b=$(( 1 << ($(< /sys/fs/selinux/class/$3/perms/$4) - 1) ))
  exec 3<>/sys/fs/selinux/access; printf '%s %s %s %x' "$1" "$2" "$c" "$b" >&3; read -r a _ <&3; exec 3>&-
  if (( 0x$a & b )); then echo yes; else echo no; fi; }
check() { if [ "$2" = "$3" ]; then echo "ok   $1" >> /tmp/out/probe.log; else echo "FAIL $1: got '$2', want '$3'" >> /tmp/out/probe.log; fi; }
group() { for d in /sys/bus/pci/drivers/vfio-pci/0000:*; do [[ $(< $d/class) == $1* ]] && basename "$(readlink $d/iommu_group)" && return; done; }
net=$(stat -c %C /dev/vfio/"$(group 0x02)"); usb=$(stat -c %C /dev/vfio/"$(group 0x0c03)")
check "each network qube's devices carry its category" "${net##*:} ${usb##*:}" "c4 c5"
# Categories constrain read, write and ioctl, which an open for use checks too; not open alone.
ch=system_u:system_r:cells_ch_t:s0:c5
check "sys-usb's VMM may use its controller" "$(allowed $ch "$usb" chr_file read) $(allowed $ch "$usb" chr_file write)" "yes yes"
check "but SELinux refuses it sys-net's card" "$(allowed $ch "$net" chr_file read) $(allowed $ch "$net" chr_file write)" "no no"
# sys-usb's controller: the host's USB driver had it in the initramfs (a keyboard there could unlock the disk), and
# usb-claim gave it to pci-stub there, before the switch to the real root. Times are seconds since boot.
usbaddr=$(for d in /sys/bus/pci/devices/*; do [[ $(< $d/class) == 0x0c03* ]] && basename $d; done | head -1)
at() { journalctl -b -o short-monotonic --no-pager | grep -m1 -E "$1" | sed -E 's/^\[ *([0-9]+)\.([0-9]+)\].*/\1\2/'; }
host=$(at "xhci_hcd $usbaddr"); stub=$(at "usb-claim: $usbaddr belongs to sys-usb \(pci-stub\)"); root=$(at "Switching root")
check "the host's USB driver had sys-usb's controller in the initramfs" "$([ -n "$host" ] && [ -n "$root" ] && [ "$host" -lt "$root" ] && echo yes)" yes
check "and pci-stub took it there, before the switch to the real root" "$([ -n "$stub" ] && [ "$host" -lt "$stub" ] && [ "$stub" -lt "$root" ] && echo yes)" yes
# Confined base services that may write any ordinary file (non_security_file_type) may not write a qube's disk.
disk=$(stat -c %C /var/lib/cells/private/work.img)
check "abrt and chronyc may not write a qube's disk" "$(allowed system_u:system_r:abrt_dump_oops_t:s0 "$disk" file write) $(allowed system_u:system_r:chronyc_t:s0 "$disk" file write)" "no no"
# The input proxy: Shift presses on sys-usb's keyboard (run.sh injects them) reach the host's virtual keyboard, and
# cellsd logged the refused mouse.
kbd=$(for d in /sys/class/input/event*; do grep -q '^cells sys-usb keyboard' $d/device/name 2>/dev/null && basename $d; done | head -1)
shifts=$([ -n "$kbd" ] && timeout 6 python3 -Ic 'import struct,sys
n=0
with open(sys.argv[1],"rb") as f:
    while True:
        e=f.read(24)
        if len(e)<24: break
        t,c,v=struct.unpack("HHi",e[16:])
        if t==1 and c==42: n+=1; print(n,flush=True)' /dev/input/$kbd | tail -1)
check "keys pressed on sys-usb's keyboard reach the desktop" "$([ "${shifts:-0}" -gt 0 ] && echo yes)" yes
check "cellsd refused the mouse, as input.conf says" "$(journalctl -b -u cellsd -o cat | grep -q 'input: a mouse from sys-usb: refused' && echo yes)" yes
mkdir -p /run/results; cp /tmp/out/* /run/results/ 2>/dev/null
cd /run/results || exit 1
{ getenforce; cat /proc/cmdline; for m in kvm_intel kvm_amd; do cat /sys/module/$m/parameters/nested 2>/dev/null; done; uptime; systemctl --failed --no-legend; } > host.txt
{ for d in /sys/bus/pci/devices/*; do [[ $(< $d/class) == 0x02* ]] && echo "NIC ${d##*/} driver=$(basename "$(readlink $d/driver)")"; done
  echo "HOST-ADDRESSES: $(ip -br addr | awk '$1 != "lo" && $3 != "" {print}' | tr '\n' ';')"; echo "HOST-ROUTES: $(ip route; ip -6 route | grep -v '^\(fe80\|::1\|multicast\)')"
  ls -lZ /dev/vfio; journalctl -b --no-pager -o cat -u 'cells-sys@sys-net' | grep -a cells-netinfo; systemctl status --no-pager -n 25 cells-net 'cells-sys@*' cellsd; journalctl -b --no-pager -o cat -u cellsd; } > net.txt 2>&1
{ ausearch -m avc,user_avc -ts boot 2>/dev/null || journalctl -b -k -g 'avc:' --no-pager; } > avc.txt
# Every denial must be one of these, whose causes are known and harmless (docs/DECISIONS.md, "Expected SELinux denials").
# The last is this test's own (probe.sh): without it the log was not read, and an empty list would prove nothing.
known='\{ mac_admin \} .*comm="chcon" .*scontext=system_u:system_r:tuned_t:s0 .*tclass=capability2
\{ relabelto \} .*comm="bootc" .*scontext=system_u:system_r:tuned_t:s0 tcontext=system_u:object_r:install_exec_t:s0 tclass=file
\{ write \} .*comm="tuned-ppd" name="__pycache__" .*scontext=system_u:system_r:tuned_ppd_t:s0 tcontext=system_u:object_r:lib_t:s0 tclass=dir
\{ read \} .*comm="systemd" name="root.key" .*scontext=system_u:system_r:init_t:s0 tcontext=system_u:object_r:named_cache_t:s0 tclass=lnk_file
\{ create \} .*comm="unshare" scontext=unconfined_u:unconfined_r:unconfined_t:.* tclass=user_namespace'
grep 'avc: *denied' avc.txt | grep -vE "$known" > avc-unexpected.txt
if ! grep -q 'comm="unshare".*tclass=user_namespace' avc.txt; then echo "FAIL no unexpected SELinux denials: the log lacks the test's own" >> probe.log
elif [ -s avc-unexpected.txt ]; then echo "FAIL no unexpected SELinux denials: $(wc -l < avc-unexpected.txt), see avc-unexpected.txt" >> probe.log
else echo "ok   no unexpected SELinux denials" >> probe.log; fi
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
