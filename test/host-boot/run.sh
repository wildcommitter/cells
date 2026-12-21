#!/usr/bin/env bash
# Boot the host image's root filesystem in headless QEMU with its own kernel arguments.
# Tests SELinux, KVM and the session. It does not test bootc install, UEFI or the ISO.
# Usage: run.sh WORK_DIR IMAGES_DIR [PERMISSIVE]   (rootless; writes only to WORK_DIR and podman storage)
# PERMISSIVE=1 only logs what SELinux would block for crosvm.
# IMAGES_DIR holds templates/{fedora-minimal,fedora-work,fedora-dvm,debian-minimal,sys-net,sys-firewall}.raw and kernels/{app,nested,net,firewall}
set -euo pipefail
here=$(dirname "$(realpath "$0")"); work=$(realpath -m "$1"); images=$(realpath "$2") permissive=${3:-0}
mkdir -p "$work/ctx/guest" "$work/out"
cp "$here"/{Containerfile,cells-test.service,var-lib-cells-templates.mount,export.sh,label.sh,probe.sh} "$work/ctx/"; chmod +x "$work"/ctx/*.sh
cp -r "$here/cells" "$work/ctx/"; rm -rf "$work"/ctx/guest/{templates,kernels}; cp -rLf "$images/kernels" "$work/ctx/guest/"; chmod -R u+w "$work/ctx"
podman build -q --build-arg PERMISSIVE="$permissive" -t localhost/cells-host-test "$work/ctx"
rm -f "$work/root.img"; truncate -s 20G "$work/root.img"
# In the user namespace, so files keep their owners.
podman unshare bash -euc '
  m=$(podman image mount localhost/cells-host-test); trap "podman image unmount localhost/cells-host-test >/dev/null" EXIT
  k=$(ls -d "$m"/usr/lib/modules/*/ | head -1); cp "$k/vmlinuz" "$k/initramfs.img" "$1/"
  cp "$m/usr/lib/bootc/kargs.d/10-secureblue.toml" "$1/"
  mkfs.ext4 -q -E lazy_itable_init=1 -d "$m" "$1/root.img"' _ "$work"
chmod u+rw "$work"/{vmlinuz,initramfs.img}
rm -f "$work/templates.img"; truncate -s 40G "$work/templates.img"; mkfs.ext4 -q -E root_owner=0:0 -d "$images/templates" "$work/templates.img"
kargs=$(python3 -Ic 'import tomllib,sys;print(" ".join(tomllib.load(open(sys.argv[1],"rb"))["kargs"]))' "$work/10-secureblue.toml")
vm() { # vm TIMEOUT KARGS
  timeout "$1" qemu-system-x86_64 -name cells-host-test -machine q35,accel=kvm,kernel-irqchip=split -cpu host -smp 8 -m 14G -nodefaults -no-reboot \
    -device intel-iommu,intremap=on,caching-mode=on -netdev user,id=wan -device e1000e,netdev=wan \
    -kernel "$work/vmlinuz" -initrd "$work/initramfs.img" -append "root=/dev/vda rw console=ttyS0 $2" \
    -drive file="$work/root.img",format=raw,if=virtio,cache=unsafe -drive file="$work/templates.img",format=raw,if=virtio,readonly=on -device virtio-vga-gl -display egl-headless \
    -device virtio-rng-pci -serial file:"$work/out/console.log" -serial file:"$work/out/results.b64" || echo "vm exit $?"
}
# A rootless build cannot store SELinux labels: label the disk from inside a VM first.
time vm 100 "selinux=0 init=/usr/share/cells-test/label.sh"
tr -d '\0' < "$work/out/results.b64"; echo
grep -q '^setfiles exit 0' "$work/out/results.b64" && grep -q cells_crosvm_exec_t "$work/out/results.b64" ||
  { echo "labelling failed"; tail -30 "$work/out/console.log" | cut -c1-200; exit 1; }
time vm 240 "$kargs"
cd "$work/out"; sed '/^END/d' results.b64 | base64 -di | tar xz; ls -l
