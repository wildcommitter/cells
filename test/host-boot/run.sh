#!/usr/bin/env bash
# Boot the host image's root filesystem in headless QEMU with its own kernel arguments.
# Tests SELinux, KVM and the session. It does not test bootc install, UEFI or the ISO.
# Usage: run.sh WORK_DIR [PERMISSIVE]   (rootless; writes only to WORK_DIR and podman storage)
# PERMISSIVE=1 only logs what SELinux would block for crosvm; PERMISSIVE=DOMAIN[,DOMAIN]... does it for others.
# Either also turns off dontaudit rules, so that denials SELinux would hide (a dropped file descriptor) are logged.
set -euo pipefail
here=$(dirname "$(realpath "$0")"); work=$(realpath -m "$1"); permissive=${2:-0}
mkdir -p "$work/ctx/guest" "$work/out"
cp "$here"/{Containerfile,cells-test.service,export.sh,label.sh,probe.sh} "$work/ctx/"; chmod +x "$work"/ctx/*.sh
cp -r "$here/cells" "$here/pipewire" "$work/ctx/"; mkdir -p "$work/ctx/isos"; cp --reflink=auto "$here"/../../out/isos/alpine-virt-*.iso "$work/ctx/isos/"; rm -rf "$work"/ctx/guest/{templates,kernels};  chmod -R u+w "$work/ctx"
podman build -q --build-arg PERMISSIVE="$permissive" -t localhost/cells-host-test "$work/ctx"
rm -f "$work/root.img"; truncate -s 30G "$work/root.img"
# A USB stick on its own controller, for sys-usb.
rm -f "$work/stick.img"; truncate -s 64M "$work/stick.img"
# In the user namespace, so files keep their owners.
podman unshare bash -euc '
  m=$(podman image mount localhost/cells-host-test); trap "podman image unmount localhost/cells-host-test >/dev/null" EXIT
  k=$(ls -d "$m"/usr/lib/modules/*/ | head -1); cp "$k/vmlinuz" "$k/initramfs.img" "$1/"
  cat "$m"/usr/lib/bootc/kargs.d/*.toml > "$1/kargs.toml"
  mkfs.ext4 -q -E lazy_itable_init=1 -d "$m" "$1/root.img"' _ "$work"
chmod u+rw "$work"/{vmlinuz,initramfs.img}
# Every kargs.d file, as bootc would apply them.
kargs=$(python3 -Ic 'import re,sys;print(" ".join(re.findall(r"\"([^\"]+)\"", "".join(l.split("#")[0] for l in open(sys.argv[1]) if "match-architectures" not in l))))' "$work/kargs.toml")
vm() { # vm TIMEOUT KARGS
  timeout "$1" qemu-system-x86_64 -name cells-host-test -machine q35,accel=kvm,kernel-irqchip=split -cpu host -smp 8 -m 14G -nodefaults -no-reboot \
    -device intel-iommu,intremap=on,caching-mode=on -netdev user,id=wan -device e1000e,netdev=wan \
    -kernel "$work/vmlinuz" -initrd "$work/initramfs.img" -append "root=/dev/vda rw console=ttyS0 $2" \
    -drive file="$work/root.img",format=raw,if=virtio,cache=unsafe -device virtio-vga-gl -display egl-headless \
    -device qemu-xhci,id=usbtest -drive if=none,id=stick,format=raw,file="$work/stick.img" -device usb-storage,bus=usbtest.0,drive=stick \
    -device usb-kbd,bus=usbtest.0,id=cellskbd -device usb-mouse,bus=usbtest.0,id=cellsmouse -qmp unix:"$work/qmp.sock",server=on,wait=off \
    -device virtio-rng-pci -serial file:"$work/out/console.log" -serial file:"$work/out/results.b64" || echo "vm exit $?"
}
# A rootless build cannot store SELinux labels: label the disk from inside a VM first.
time vm 100 "selinux=0 init=/usr/share/cells-test/label.sh"
tr -d '\0' < "$work/out/results.b64"; echo
grep -q '^setfiles exit 0' "$work/out/results.b64" && grep -q cells_crosvm_exec_t "$work/out/results.b64" ||
  { echo "labelling failed"; tail -30 "$work/out/console.log" | cut -c1-200; exit 1; }
# A key on sys-usb's keyboard every two seconds, for the input proxy (export.sh).
"$here/inject-keys.py" "$work/qmp.sock" 2> "$work/inject.log" & injector=$!
time vm 420 "$kargs"
kill $injector 2>/dev/null || true
cd "$work/out"; sed '/^END/d' results.b64 | base64 -di | tar xz; ls -l
