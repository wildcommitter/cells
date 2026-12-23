#!/usr/bin/bash
# Hands sys-usb's USB controllers to pci-stub at the end of the initramfs: after the root file system is unlocked and
# mounted, so a USB keyboard or token can answer the unlock prompt, and before the system and its USB stack start.
# Fedora builds the USB host drivers into the kernel, so the host has the controllers until then.
check() { return 0; }
depends() { return 0; }
install() {
  inst_multiple bash sed tr grep basename readlink
  inst_simple /usr/libexec/cells/usb-claim
  inst_hook pre-pivot 90 "$moddir/cells-usb-hide.sh"
}
