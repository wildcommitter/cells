#!/usr/bin/env bash
# Install test: the test ISO installs unattended onto a blank disk under UEFI, then the installed system and the qcow2
# each boot once and report their state (iso/test/install-check). Both reports must match. Rootless.
#   iso/test/install.sh ISO_DIR WORK_DIR     (ISO_DIR as made by iso/build-in-vm.sh)
set -euo pipefail
iso=$(find "$(realpath "$1")" -name '*.iso' | head -1); qcow=$(find "$(realpath "$1")" -name '*.qcow2' | head -1)
[ -n "$iso" ] && [ -n "$qcow" ] || { echo "need an ISO and a qcow2 in $1"; exit 1; }
work=$(realpath -m "$2"); mkdir -p "$work"; rm -f "$work"/*.log
code=/usr/share/edk2/x64/OVMF_CODE.4m.fd; vars=/usr/share/edk2/x64/OVMF_VARS.4m.fd
vm() { # NAME TIMEOUT DISK [QEMU ARGS]...
  local name=$1 time=$2 disk=$3; shift 3
  [ -f "$work/$name.vars" ] || cp "$vars" "$work/$name.vars"
  timeout "$time" qemu-system-x86_64 -name "cells-$name" -machine q35,accel=kvm,kernel-irqchip=split -cpu host -smp 8 -m 12G \
    -nodefaults -no-reboot -device intel-iommu,intremap=on,caching-mode=on \
    -drive if=pflash,format=raw,readonly=on,file="$code" -drive if=pflash,format=raw,file="$work/$name.vars" \
    -drive file="$disk",if=virtio,cache=unsafe -netdev user,id=wan -device e1000e,netdev=wan \
    -device virtio-vga-gl -display egl-headless -device virtio-rng-pci \
    -serial file:"$work/$name-console.log" -serial file:"$work/$name.log" "$@" || echo "$name: qemu exit $?"
}
report() { grep -a '^CHECK' "$work/$1.log" | tr -d '\r' | grep -vE '^CHECK (nic|user)' ; }
rm -f "$work/disk.qcow2" "$work/installed.vars"; qemu-img create -q -f qcow2 "$work/disk.qcow2" 64G
echo "installing $(basename "$iso")"; vm install 2400 "$work/disk.qcow2" -cdrom "$iso" -boot d
echo "first boot of the installed system"; vm installed 900 "$work/disk.qcow2"
cp --reflink=auto "$qcow" "$work/image.qcow2"; qemu-img resize -q "$work/image.qcow2" 64G
echo "first boot of the qcow2"; vm image 900 "$work/image.qcow2"
report installed > "$work/installed.report"; report image > "$work/image.report"
cat "$work/installed.report"; for r in installed image; do echo "$r: $(grep -a '^FAILED' "$work/$r.log" | tr -d '\r')"; done
grep -q '^CHECK end' "$work/installed.report" || { echo "FAIL the installed system did not finish its report"; tail -20 "$work/install-console.log" "$work/installed-console.log" | cut -c1-200; exit 1; }
if grep -aq '^CHECK user 1' "$work/installed.log"; then echo "ok   the installer's user can control qubes"; else echo "FAIL the installer's user cannot control qubes"; exit 1; fi
if diff "$work/installed.report" "$work/image.report"; then echo "ok   the installed system matches the qcow2"; else echo "FAIL they differ"; exit 1; fi
