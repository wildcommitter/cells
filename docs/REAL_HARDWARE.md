# Only on real hardware

QEMU cannot test these. Check them on the machine before trusting it.

## Primary desktop (i7-14700KF, Radeon R9700, Intel X550 and I226-V)
- [ ] niri runs on the R9700, and qube windows appear with their border colours.
- [ ] sys-net gets the X550 (ixgbe) and the I226-V (igc), with MSI-X interrupts, and gets an address by DHCP.
- [ ] The cards' IOMMU groups contain nothing else the host needs (`find /sys/kernel/iommu_groups/ -type l`).
- [ ] Ctrl+Shift+C and Ctrl+Shift+V with real key presses; the swaynag question with a real click.
- [ ] Audio: a qube with `audio = true` plays through the real sound card; Firefox in it plays a video's sound;
      with `microphone = true` it records, and without it the qube has no capture device.
- [ ] Suspend and resume with sys-net holding the cards.
- [ ] A Qubes OS 4.3 installer boots in a standalone qube with nested on, up to a working dom0 desktop (standalone qubes exist; tested only with a small Alpine ISO).
- [ ] With `iommu=on network=on`, that Qubes OS sees the IOMMU and its sys-net gets the e1000e card and an address.
- [ ] `ujust audit-secureblue` passes, or each failure is explained in THREAT_MODEL.md.
- [ ] Boot times per qube, and memory use with five qubes running.

## ThinkPad X1 Carbon Gen 12 (Intel iGPU, Intel Wi-Fi)
- [ ] niri on the Intel iGPU.
- [ ] Wi-Fi in sys-net: needs iwlwifi and its firmware in the sys-net kernel and template, which are not there yet.
- [ ] Suspend and resume, lid close, battery.
- [ ] USB: sys-usb on the real controllers; see the sys-usb section below.

## sys-usb
- [ ] `lspci -D | grep USB`, and `ls /sys/bus/pci/devices/ADDR/iommu_group/devices` for each: pick a controller in a
      group of its own that has no keyboard or mouse on it. Put its address in `/etc/cells/sys-usb.conf`, reboot.
- [ ] With the disk encrypted: a USB keyboard or FIDO2 token on that controller still answers the unlock prompt, and
      `journalctl -b -k | grep usb-claim` shows it handed to pci-stub in the initramfs.
- [ ] `cellctl usb list` shows a stick plugged into it; the tray icon lists it; attach it to a qube, read a file, detach.
- [ ] The keyboard still works on the host.
- [ ] A USB keyboard plugged into sys-usb's controller asks once, then types on the desktop; a mouse there works at once.
