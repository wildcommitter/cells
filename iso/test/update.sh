#!/usr/bin/env bash
# Update test: a qcow2 of the test image boots with a disk carrying a newer image twice, unsigned and signed.
# The unsigned one must be refused, the signed one switched to, and the next boot must run it. Rootless.
#   iso/test/update.sh OUT_DIR        (needs localhost/cells-host:dev and OUT_DIR/keys/cosign.key)
set -euo pipefail
here=$(dirname "$(realpath "$0")"); out=$(realpath "$1"); work=$out/update-test; rm -rf "$work"; mkdir -p "$work/upd"
R=github:NixOS/nixpkgs/23bf3288d87fd6d46b0f2ef6e7050b770839f5d6
podman build -q -t localhost/cells-host:update-base "$here" > /dev/null
printf 'FROM localhost/cells-host:update-base\nRUN echo next > /usr/share/cells/update-marker && bootc container lint\n' |
  podman build -q -t localhost/cells-host:update-next -f - "$work" > /dev/null
# Signed exactly as docs/INSTALL.md says, into a directory: an OCI archive cannot hold sigstore signatures.
# The unsigned copy is the same image.
printf '' > "$work/pass"
nix shell $R#skopeo -c skopeo copy -q --sign-by-sigstore-private-key "$out/keys/cosign.key" --sign-passphrase-file "$work/pass" --sign-identity localhost/cells-host:update-next \
  containers-storage:localhost/cells-host:update-next dir:"$work/upd/signed"
nix shell $R#skopeo -c skopeo copy -q containers-storage:localhost/cells-host:update-next dir:"$work/upd/unsigned"
truncate -s 64G "$work/upd.img"; mkfs.ext4 -q -L CELLSUPD -E root_owner=0:0 -d "$work/upd" "$work/upd.img"; rm -rf "$work/upd"
ONLY=qcow2 "$here/../build-in-vm.sh" localhost/cells-host:update-base localhost/cells-installer:dev "$out" > "$work/build.log" 2>&1 ||
  { tail -5 "$work/build.log"; exit 1; }
qemu-img convert -O qcow2 "$(find "$out/iso/out/qcow2" -name '*.qcow2' | head -1)" "$work/disk.qcow2"; qemu-img resize -q "$work/disk.qcow2" 64G
code=/usr/share/edk2/x64/OVMF_CODE.4m.fd; cp /usr/share/edk2/x64/OVMF_VARS.4m.fd "$work/vars"
boot() { timeout 900 qemu-system-x86_64 -name cells-update -machine q35,accel=kvm,kernel-irqchip=split -cpu host -smp 8 -m 12G \
  -nodefaults -no-reboot -device intel-iommu,intremap=on,caching-mode=on \
  -drive if=pflash,format=raw,readonly=on,file=$code -drive if=pflash,format=raw,file="$work/vars" \
  -drive file="$work/disk.qcow2",if=virtio,cache=unsafe -drive file="$work/upd.img",format=raw,if=virtio,readonly=on \
  -netdev user,id=wan -device e1000e,netdev=wan -device virtio-vga-gl -display egl-headless -device virtio-rng-pci \
  -serial file:"$work/$1-console.log" -serial file:"$work/$1.log" || true; grep -a '^CHECK\|^DETAIL' "$work/$1.log" | tr -d '\r'; }
echo "== first boot: update"; first=$(boot first); echo "$first"
echo "== second boot"; second=$(boot second); echo "$second"
fail=0; is() { if [[ $2 == $3 ]]; then echo "ok   $1"; else echo "FAIL $1: got '$2', want '$3'"; fail=1; fi; }
is "an unsigned image is refused" "$(grep '^CHECK update-unsigned' <<< "$first")" "CHECK update-unsigned refused"
is "a signed image is switched to" "$(grep '^CHECK update-signed' <<< "$first")" "CHECK update-signed switched"
is "the next boot runs it" "$(grep '^CHECK update-marker' <<< "$second")" "CHECK update-marker next"
is "and it is still enforcing, with the qubes up" "$(grep -E '^CHECK (selinux|services)' <<< "$second" | xargs)" "CHECK selinux Enforcing CHECK services active active active active"
exit $fail
