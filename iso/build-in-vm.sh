#!/usr/bin/env bash
# Build the installer ISO and a qcow2 of a host image, rootless: bootc-image-builder needs root, so it runs
# as root inside a throwaway Fedora VM. Nothing on this machine runs as root.
#   iso/build-in-vm.sh IMAGE INSTALLER_IMAGE OUT_DIR       ONLY=iso builds just the ISO, ONLY=qcow2 just the qcow2
# The image is signed in the VM with OUT_DIR/keys/cosign.key, which never leaves this machine.
set -euo pipefail
here=$(dirname "$(realpath "$0")"); image=$1; installer=$2; out=$(realpath -m "$3")
cloud=$out/builder/Fedora-Cloud-Base-Generic-45-1.4.x86_64.qcow2
builder=ghcr.io/osbuild/image-builder-cli@sha256:ce9e54b17f3e5bc126e9fca45d731c809a36f0147908357ccc18e530f8a4f761
[ -f "$cloud" ] || { echo "missing $cloud: download and verify it first (see docs/INSTALL.md)"; exit 1; }
work=$out/iso-work; rm -rf "$work"; mkdir -p "$work/data" "$work/seed"
podman save --format oci-archive -o "$work/data/host.oci" "$image"
[ "${ONLY:-}" = qcow2 ] || podman save --format oci-archive -o "$work/data/installer.oci" "$installer"
cp "$out/keys/cosign.key" "$work/data/cosign.key"
cat > "$work/data/job.sh" <<JOB
set -eux
[ ! -f /data/installer.oci ] || podman load -i /data/installer.oci
podman load -i /data/host.oci
mkdir -p /data/out
run() { podman run --rm --privileged --security-opt label=type:unconfined_t \\
  -v /var/lib/containers/storage:/var/lib/containers/storage -v /data:/data $builder build --output-dir /data/out "\$@"; }
# The ISO first, from the unsigned copy: image-builder must convert the image to put it in the ISO, which a signature
# forbids. The installer's own policy accepts it; the installed system then trusts only signed updates.
[ "${ONLY:-}" = qcow2 ] ||
run --bootc-ref $installer --bootc-installer-payload-ref $image --bootc-default-fs btrfs generic-iso
[ "${ONLY:-}" != iso ] || { find /data/out -type f -exec ls -l {} +; exit 0; }
# Then the same image again, signed while it is loaded, so the stored manifest is the one the signature covers.
podman rmi $image
dnf -q -y install skopeo qemu-img
printf '' > /data/pass
skopeo copy --quiet --sign-by-sigstore-private-key /data/cosign.key --sign-passphrase-file /data/pass oci-archive:/data/host.oci containers-storage:$image
shred -u /data/cosign.key
rm -f /data/host.oci /data/installer.oci
# The qcow2 by bootc itself: image-builder strips signatures when it copies the image, and our policy then rightly
# refuses it. bootc installs from the signed copy in local storage, as the installer does.
truncate -s 64G /data/disk.raw
podman run --rm --privileged --pid=host --security-opt label=type:unconfined_t -v /dev:/dev \\
  -v /var/lib/containers:/var/lib/containers -v /data:/data $image \\
  bootc install to-disk --via-loopback --generic-image --filesystem btrfs --wipe /data/disk.raw
mkdir -p /data/out/qcow2; qemu-img convert -O qcow2 /data/disk.raw /data/out/qcow2/disk.qcow2; rm /data/disk.raw
find /data/out -type f -exec ls -l {} +
JOB
truncate -s 80G "$work/data.img"; mkfs.ext4 -q -E root_owner=0:0 -d "$work/data" "$work/data.img"; rm -rf "$work/data"
printf 'instance-id: cells-iso\nlocal-hostname: cells-iso\n' > "$work/seed/meta-data"
cat > "$work/seed/user-data" <<'CI'
#cloud-config
growpart: {mode: auto}
runcmd:
  - [sh, -c, "mkdir -p /data && mount /dev/vdb /data && sh /data/job.sh > /dev/ttyS1 2>&1; echo JOB-EXIT $? > /dev/ttyS1; sync; poweroff"]
CI
truncate -s 2M "$work/seed.img"; mkfs.vfat -n CIDATA "$work/seed.img" > /dev/null; mcopy -i "$work/seed.img" "$work/seed"/* ::
qemu-img create -q -f qcow2 -b "$cloud" -F qcow2 "$work/os.qcow2" 60G
timeout 3600 qemu-system-x86_64 -name cells-iso-builder -machine q35,accel=kvm -cpu host -smp 8 -m 12G -nodefaults -no-reboot -display none \
  -drive file="$work/os.qcow2",if=virtio -drive file="$work/data.img",format=raw,if=virtio -drive file="$work/seed.img",format=raw,if=virtio \
  -netdev user,id=n -device virtio-net-pci,netdev=n -device virtio-rng-pci -serial file:"$work/console.log" -serial file:"$work/job.log" || true
tail -3 "$work/job.log"; grep -q 'JOB-EXIT 0' "$work/job.log" || { echo "build failed, see $work/job.log"; exit 1; }
# debugfs skips a directory that already exists, so it unpacks into a fresh one; then files replace their old copies.
rm -rf "$work/unpack"; mkdir -p "$work/unpack" "$out/iso"; debugfs -R "rdump /out $work/unpack" "$work/data.img" 2> /dev/null
cp -r --reflink=auto "$work/unpack/out/." "$out/iso/out/"; rm -rf "$work/unpack"
[ -n "$(find "$out/iso" -name '*.iso')" ] || [ "${ONLY:-}" = qcow2 ] || { echo "no ISO came out of the VM"; exit 1; }
find "$out/iso" -type f -exec ls -l {} +; rm -f "$work/data.img" "$work/os.qcow2"
