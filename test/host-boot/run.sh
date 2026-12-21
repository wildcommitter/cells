#!/usr/bin/env bash
# Boot the host image's root filesystem in headless QEMU with its own kernel arguments.
# Tests SELinux, KVM and the session. It does not test bootc install, UEFI or the ISO.
# Usage: [SECCOMP_DIR=crosvm/jail/seccomp/x86_64] run.sh WORK_DIR SPIKE_GUEST_DIR IMAGES_DIR [PERMISSIVE]
# IMAGES_DIR holds templates/{fedora-minimal,sys-net,sys-firewall}.raw and kernels/{app,net,firewall}
# PERMISSIVE=1 only logs what SELinux and seccomp would block for crosvm; it needs SECCOMP_DIR.
# (rootless; writes only to WORK_DIR and podman storage)
set -euo pipefail
here=$(dirname "$(realpath "$0")"); work=$(realpath -m "$1"); guest=$(realpath "$2"); images=$(realpath "$3") permissive=${4:-0}
mkdir -p "$work/ctx/guest" "$work/out"
cp "$here"/{Containerfile,cells-test.service,cells-test-taps.service,export.sh,label.sh,probe.sh} "$work/ctx/"; chmod +x "$work"/ctx/*.sh
cp -Lf "$guest"/{bzImage,initrd,store.img} "$work/ctx/guest/"; rm -rf "$work"/ctx/guest/{templates,kernels}; cp -rLf --reflink=auto "$images"/{templates,kernels} "$work/ctx/guest/"; cp "$here/../net/work-probe.sh" "$work/ctx/"; chmod -R u+w "$work/ctx"
rm -rf "$work/ctx/seccomp"; [ "$permissive" = 0 ] || cp -r "$SECCOMP_DIR" "$work/ctx/seccomp"
podman build -q --build-arg PERMISSIVE="$permissive" -t localhost/cells-host-test "$work/ctx"
rm -f "$work/root.img"; truncate -s 20G "$work/root.img"
# In the user namespace, so files keep their owners.
podman unshare bash -euc '
  m=$(podman image mount localhost/cells-host-test); trap "podman image unmount localhost/cells-host-test >/dev/null" EXIT
  k=$(ls -d "$m"/usr/lib/modules/*/ | head -1); cp "$k/vmlinuz" "$k/initramfs.img" "$1/"
  cp "$m/usr/lib/bootc/kargs.d/10-secureblue.toml" "$1/"
  mkfs.ext4 -q -E lazy_itable_init=1 -d "$m" "$1/root.img"' _ "$work"
chmod u+rw "$work"/{vmlinuz,initramfs.img}
kargs=$(python3 -Ic 'import tomllib,sys;print(" ".join(tomllib.load(open(sys.argv[1],"rb"))["kargs"]))' "$work/10-secureblue.toml")
vm() { # vm TIMEOUT KARGS
  timeout "$1" qemu-system-x86_64 -name cells-host-test -machine q35,accel=kvm,kernel-irqchip=split -cpu host -smp 8 -m 10G -nodefaults -no-reboot \
    -device intel-iommu,intremap=on,caching-mode=on -netdev user,id=wan -device e1000e,netdev=wan \
    -kernel "$work/vmlinuz" -initrd "$work/initramfs.img" -append "root=/dev/vda rw console=ttyS0 $2" \
    -drive file="$work/root.img",format=raw,if=virtio,cache=unsafe -device virtio-vga-gl -display egl-headless \
    -device virtio-rng-pci -serial file:"$work/out/console.log" -serial file:"$work/out/results.b64" || echo "vm exit $?"
}
# A rootless build cannot store SELinux labels: label the disk from inside a VM first.
time vm 100 "selinux=0 init=/usr/share/cells-test/label.sh"
tr -d '\0' < "$work/out/results.b64"; echo
grep -q '^setfiles exit 0' "$work/out/results.b64" && grep -q cells_crosvm_exec_t "$work/out/results.b64" ||
  { echo "labelling failed"; tail -30 "$work/out/console.log" | cut -c1-200; exit 1; }
time vm 130 "$kargs"
cd "$work/out"; sed '/^END/d' results.b64 | base64 -di | tar xz; ls -l
