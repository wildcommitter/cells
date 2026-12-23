# cells

A Qubes-like desktop on one Fedora host with KVM. Every program runs in a small virtual machine, a *qube*, and the
host only draws their windows. The host has no network of its own.

- **Host:** a bootc image based on secureblue (Fedora 45, hardened), with the niri compositor. It owns the GPU, input
  and audio, and runs no network.
- **Qubes:** crosvm microVMs from read-only templates (Fedora and Debian), each with a private volume for `/home`.
  Disposables start fresh and are deleted when they close.
- **Network:** `sys-net` holds the network card (VFIO, in Cloud Hypervisor); `sys-firewall` sits between it and the
  app qubes. The host only bridges them, with no address of its own.
- **Lab network:** `sys-bridge` gives qubes with `bridge = true` a second card with DHCP and IPv6 (SLAAC), where they reach each other
  freely. For labs; it has no way out.
- **Windows:** each qube's windows pass through `cells-wlproxy`, a filtering Wayland proxy. It allows a short list of
  protocols, puts the qube's name in every title, and keeps a separate clipboard per qube. Ctrl+Shift+C and V copy
  between qubes.
- **Calls between qubes:** `cellsd` brokers them over vsock, under a policy of allow, deny or ask (file copy, open in a
  disposable, open a link, SSH agent).
- **Standalone qubes:** full VMs that boot an installer ISO into their own disk (QEMU), with nested virtualization
  where asked for. The first target is Qubes OS 4.3.
- **Updates:** signed with your own key (cosign). The host refuses images that aren't.

## Status
It ran in QEMU, and the tests passed there with SELinux enforcing. **Per-qube SELinux categories, IPv6 and the
lab network are newer than that run and have not passed the full host boot test yet.** **Nothing has run on real hardware yet.**
[`docs/REAL_HARDWARE.md`](docs/REAL_HARDWARE.md) lists what to check first. Don't rely on it before then; the known
gaps are in [`docs/THREAT_MODEL.md`](docs/THREAT_MODEL.md).

## Layout
| Path | What it is |
|---|---|
| `cellsd/` | Rust: `cellsd` (the daemon), `cellctl` (the command line), `cells-agent` (inside qubes) |
| `wlproxy/` | Rust: `cells-wlproxy` and `cells-wlctx` |
| `guest/` | Guest kernel config and mkosi templates |
| `host/` | The host image: Containerfile, files it installs, SELinux module |
| `iso/` | Installer ISO and qcow2, built in a throwaway VM; install and update tests |
| `test/` | Network, window-proxy and full host-boot tests |
| `nix/` | Patches to crosvm, Cloud Hypervisor and wayland-proxy-virtwl |
| `docs/` | Install guide, threat model, design decisions, hardware checklist |

## Build and test
You need Nix with flakes, Podman, and KVM. Nothing runs as root on the build machine.

```sh
nix run .#build-templates   # guest templates
nix run .#build-host        # the host image, localhost/cells-host:dev
nix run .#build-iso         # installer ISO and qcow2 (needs a signing key, see docs/INSTALL.md)
nix run .#test              # unit tests, network test, full host boot in QEMU
iso/test/update.sh out      # signed update, end to end in QEMU
```

## Using it
```sh
cellctl list
cellctl create bank fedora-minimal green network=on
cellctl run work firefox
cellctl create lab1 fedora-minimal red bridge=on   # on the lab network, as 10.138.0.ID
cellctl run @dispvm:default-dvm foot
cellctl create qubes --standalone --iso Qubes-R4.3.0-x86_64.iso red nested=on
```
`cellctl` with no arguments lists every command.

## Documentation
- [`docs/INSTALL.md`](docs/INSTALL.md): building, installing and updating
- [`docs/THREAT_MODEL.md`](docs/THREAT_MODEL.md): what it defends against, how it compares with Qubes, known gaps
- [`docs/DECISIONS.md`](docs/DECISIONS.md): why each piece is the way it is
- [`docs/REAL_HARDWARE.md`](docs/REAL_HARDWARE.md): checks for the first real machine
