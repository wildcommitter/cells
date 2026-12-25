# Threat model: cells compared with Qubes OS

cells copies Qubes' way of working (isolated qubes, a firewall qube, policy for every call between qubes, labelled
windows, disposables) on a KVM host instead of Xen. This page says plainly where that is weaker, where it is the same
and where it is stronger. "Tested" means seen in the QEMU tests in this repository; nothing here has been reviewed by
anyone else, and nothing has run on real hardware yet.

## What it defends against
A program in one qube that is fully compromised, including its kernel, and tries to:
read or change another qube's data, reach another qube or the host over the network, watch or fake other windows,
read the clipboard of other qubes, or use another qube's services without permission.

## What it does not defend against
- An attacker with physical access, or with the disk while it is unlocked.
- Firmware, CPU and device flaws that let a guest reach the host (both Qubes and cells depend on the CPU).
- Mistakes of the owner: a policy that allows too much, or a file copied into a trusted qube.
- The host itself being compromised. Like dom0, it can do anything.

## Trust boundaries and attack surfaces
- **Guest to host:** KVM, vhost and virtio in the host kernel; the VMM processes (`crosvm`, Cloud Hypervisor, QEMU);
  `cells-wlproxy`, which checks every Wayland message against 11 globals; `cellsd` over vsock, with the caller
  identified by a CID the kernel sets; the PipeWire relay for audio; `cells-input`, which checks fixed 16-byte
  input records from `sys-usb`. A bug in any of these can reach the host.
- **Host to guest:** only through `cellsd` and `cellctl`. The host's own user can run a shell in any qube, so the
  host user is effectively root over every qube. A qube cannot reach the host except through a policy service.
- **Supply chain and install:** base images are pinned by digest and checked by signature (`host/Containerfile`);
  the builder VM's image is checked against Fedora's signed `CHECKSUM`. The installer ISO itself is unsigned:
  image-builder must convert it, so trust in it comes from its checksum, as with any installer. Installed systems
  accept only updates signed with the owner's key. `cells-firstboot` creates the standard qubes and adds the
  installer's administrators to `cells-desktop` once, before anyone can log in.
- **Side channels:** not defended by default. SMT is on unless `nosmt=force` is set; qubes share cache and KVM's
  nested code when `nested = true`. Timing through the network and audio is also open.

## Weaker than Qubes
| Area | Qubes OS | cells | Why it matters |
|---|---|---|---|
| Hypervisor TCB | Xen, a small hypervisor; dom0 is isolated by it | KVM in the full Linux kernel of the host | A kernel bug reachable from a guest (KVM, vhost, virtio) gives the attacker the host. The Linux kernel is far larger than Xen. |
| VMM | Mostly in Xen and stub domains | crosvm, Cloud Hypervisor: user processes on the host | Rust and sandboxed, but a VMM escape lands on the host, not in a stub domain. crosvm's devices run in separate processes with seccomp and their own namespaces; both VMMs' main processes have a systemd `SystemCallFilter` and no writable executable memory. |
| Compositor | dom0's compositor, with the GUI protocol kept very small | niri, a full Wayland compositor, with a filtering proxy in front | Qubes' GUI protocol is a few fixed messages. cells forwards a subset of Wayland, which is much larger. The proxy allows 11 globals and checks every message, but the compositor still parses guest-controlled data. |
| GPU | No GPU in qubes; dom0 owns it | No GPU in qubes by default; the host owns it | The same by default; GPU acceleration for qubes, if enabled later, would be weaker. |
| Network cards | sys-net, usually with VT-d | sys-net with VFIO under Cloud Hypervisor | Similar, but Cloud Hypervisor and VFIO run on the host kernel. |
| Maturity | Years of use and review | New, untested outside QEMU | The largest difference of all. |

## About the same
- Network: app qubes reach the network only through sys-firewall and sys-net; the host has no address on any interface
  (tested: no address, no route). The host switch pins each port to its MAC, IPv4 and IPv6 addresses and isolates app ports
  (tested, and the tests were seen to fail with the protections removed).
- The lab network is the exception, by choice: qubes with `bridge = true` reach each other freely there, and can pretend
  to be one another. It touches neither the host nor the other network.
- Calls between qubes: the host identifies the caller by its vsock CID, which the kernel sets; policy is first-match,
  default deny, and an error in it denies everything; `ask` uses an overlay that qubes cannot draw on (tested).
- Clipboard: per qube; text crosses only with Ctrl+Shift+C and Ctrl+Shift+V, once (tested).
- Disposables: a fresh copy each time, deleted at shutdown (tested).
- Shared folders: SFTP through cellsd, default deny, read-only enforced by the storage qube (tested). A qube that may
  mount a share read and write can change or delete everything the storage qube's user can reach, not only ~/Shared.
- Window labels: set by the host, not the guest (tested with a guest that lies about its name).

## Stronger than Qubes, or different
- The host is secureblue: a hardened, signed, read-only image with SELinux enforcing, hardened_malloc and restricted
  user namespaces. Exceptions for cells are scoped to its own SELinux domain and listed in DECISIONS.md.
- Host code that parses guest data is Rust: crosvm, Cloud Hypervisor, cells-wlproxy, cellsd.
- Each qube's VMM runs as a host user of its own, owning only that qube's disks and window socket.
- Updates: the host accepts only images signed with the owner's key.

## Exceptions to secureblue's hardening
| Exception | Scope | Reason |
|---|---|---|
| `kvm-intel.nested=1`, `kvm-amd.nested=1` | Whole host kernel | Nested virtualisation for qubes that ask for it. Every other qube has VMX/SVM hidden (tested), but KVM's nested code is reachable from those that ask. |
| User namespaces | SELinux domain `cells_crosvm_t` only | crosvm sandboxes its devices with them. Other programs still cannot create them (tested). |
| `getrandom`, `pipe` in crosvm's device filters | crosvm | hardened_malloc and pasting need them. |
| `getrandom`, non-executable `mprotect` in Cloud Hypervisor's helper threads | Cloud Hypervisor | hardened_malloc needs them. |
| Local container storage accepts only `localhost/cells-host` signed with the owner's key | Whole host | Updates come from local storage. The host cannot run other containers. |
| Qube disks are not ordinary service data | qube disks | `cells_var_lib_t`, `cells_image_t` and `cells_iso_t` lack `non_security_file_type`, so confined services that may write any ordinary file cannot write them. systemd-tmpfiles still can (`non_auth_file_type`), and rsync with `rsync_full_access` on. |

## Known gaps, to close before relying on it
Status: *closed* means fixed and tested, *owner action* means a setting or step on the machine, *hardware only*
means it cannot be checked in QEMU.
1. Closed: crosvm's and Cloud Hypervisor's main processes have a systemd system-call filter and no writable
   executable memory, and cells-wlproxy restricts itself with Landlock (DECISIONS.md). Cloud Hypervisor
   (sys-net, sys-usb), QEMU (standalone qubes) and cells-wlproxy have SELinux domains of their own, `cells_ch_t`,
   `cells_qemu_t` and `cells_wlproxy_t`. cells-wlproxy also has a seccomp allowlist, and runs as a service with
   a user of its own per qube.
2. Open: each qube has an SELinux category of its own, which covers its process, disks and window socket, and for
   sys-net and sys-usb their passed-through devices. Categories limit a VMM that was taken over; they do not
   stop a bug in KVM itself, which lands in the host's kernel.
3. Open: standalone qubes' QEMU may map writable executable memory: its SDL display uses Mesa llvmpipe
   (software GL, `gl=on`), whose JIT needs it.
4. Owner action: the private signing key has no password and lives on the build machine. Give it a password
   (`INSTALL.md`) and keep it offline.
5. Open: sys-usb's controllers leave the host at the end of the initramfs, once the root file system is unlocked,
   not when the bus is scanned: a USB keyboard or token on them must answer the unlock prompt. A device plugged
   in at boot meets the host's USB stack until then. Keyboards and mice on them reach the desktop through the
   input proxy (DECISIONS.md): a new keyboard asks first, but once allowed it types like any other.
6. Open: a qube's sound backend (vhost-device-sound) reaches the desktop's PipeWire as an ordinary client, through
   a relay: if a qube took it over, it could record from the microphone and other programs' audio, as Qubes'
   audio daemon could. It has its own user, SELinux domain and category, no network, and no microphone stream
   unless the qube has `microphone = true`.
7. Open: files copied from a qube to the host (`cellctl copy-from`) are that qube's data on the host: the host
   writes them unread, but opening one with a host program is the risk. The policy (`cells.HostCopyFrom`, ask by
   default) guards against mistakes and scripts, not against the host's own user, who also has `cellctl run`, a
   shell in any qube.
8. Hardware only: nothing has run on real hardware, including a Qubes OS 4.3 install in a standalone qube;
   see `REAL_HARDWARE.md`. In particular: Secure Boot (secureblue's keys must be enrolled), Wi-Fi in sys-net
   (no `iwlwifi` yet), suspend/resume, and the X550/I226-V cards' IOMMU groups.
9. Owner action: USBGuard is not enabled by default. Run `ujust setup-usbguard` after install, with keyboard
   and mouse plugged in.

(secureblue's audit has now been run; its results are below.)

## secureblue's audit (`ujust audit-secureblue`), on the host image in QEMU
Run by the host boot test. Changed in the image: `ia32_emulation=0`, and `trivalent_exec_flatpaks` set off at every boot (semanage cannot store it during the build).
Random MAC addresses apply in sys-net, which holds the network cards. The rest:

| Finding | Status |
|---|---|
| MAC randomization (host) | Not applicable: the host has no network cards. sys-net randomises the MAC of the physical cards. |
| DNSSEC, secure DNS, DNS over HTTPS | Not applicable: the host has no network. DNS is resolved in sys-net. |
| USBGuard not enabled | Owner's step: its policy lists the machine's own devices. Run `ujust setup-usbguard` on the real machine after install, with keyboard and mouse plugged in. |
| `nosmt=force` missing | Owner's choice: about a third less CPU on the i7-14700KF in exchange for SMT side channels between qubes. Recommended for a qube host; not set by default yet. |
| Unstable kernel arguments missing | secureblue calls them unstable; left out. |
| Webcam module enabled | Owner's choice: `ujust set-webcam-modules off`. A webcam for a qube is lent through sys-usb instead. |
| Secure Boot | QEMU had none; check on real hardware. secureblue's own keys must be enrolled. |
