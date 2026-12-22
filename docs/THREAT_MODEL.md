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

## Weaker than Qubes
| Area | Qubes OS | cells | Why it matters |
|---|---|---|---|
| Hypervisor TCB | Xen, a small hypervisor; dom0 is isolated by it | KVM in the full Linux kernel of the host | A kernel bug reachable from a guest (KVM, vhost, virtio) gives the attacker the host. The Linux kernel is far larger than Xen. |
| VMM | Mostly in Xen and stub domains | crosvm, Cloud Hypervisor: user processes on the host | Rust and sandboxed, but a VMM escape lands on the host, not in a stub domain. crosvm's devices run in separate processes with seccomp and their own namespaces; its main process has no seccomp filter of its own. |
| Compositor | dom0's compositor, with the GUI protocol kept very small | niri, a full Wayland compositor, with a filtering proxy in front | Qubes' GUI protocol is a few fixed messages. cells forwards a subset of Wayland, which is much larger. The proxy allows 11 globals and checks every message, but the compositor still parses guest-controlled data. |
| GPU | No GPU in qubes; dom0 owns it | No GPU in qubes by default; the host owns it | The same by default; GPU acceleration for qubes, if enabled later, would be weaker. |
| Network cards | sys-net, usually with VT-d | sys-net with VFIO under Cloud Hypervisor | Similar, but Cloud Hypervisor and VFIO run on the host kernel. |
| Maturity | Years of use and review | New, untested outside QEMU | The largest difference of all. |

## About the same
- Network: app qubes reach the network only through sys-firewall and sys-net; the host has no address on any interface
  (tested: no address, no route). The host switch pins each port to its MAC and IPv4 address and isolates app ports
  (tested, and the tests were seen to fail with the protections removed).
- Calls between qubes: the host identifies the caller by its vsock CID, which the kernel sets; policy is first-match,
  default deny, and an error in it denies everything; `ask` uses an overlay that qubes cannot draw on (tested).
- Clipboard: per qube; text crosses only with Ctrl+Shift+C and Ctrl+Shift+V, once (tested).
- Disposables: a fresh copy each time, deleted at shutdown (tested).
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
| `cells_var_lib_t` has the attributes of ordinary service data | qube disks | So systemd can manage them; some confined services may write them. To tighten. |

## Known gaps, to close before relying on it
1. crosvm's main process has no seccomp filter; cells-wlproxy and Cloud Hypervisor have no SELinux domain of their own.
2. All qubes share one SELinux domain; MCS categories per qube (as sVirt does) would add a second wall.
3. secureblue's own audit (`ujust audit-secureblue`) has not been run on the image.
4. The private signing key has no password, and lives on the build machine.
5. Nothing has run on the real hardware; see `REAL_HARDWARE.md`.
