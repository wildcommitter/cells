# Decisions

Evidence was checked on 2026-12-21. "Tested" means seen in the QEMU spike (`nix run .#spike-display -- DIR`).

## Host base: secureblue `sericea-main-hardened`
secureblue has no niri recipe. Its Sway image is the smallest Wayland desktop it ships.
Pinned by digest in `host/Containerfile`; signature checked with cosign against `host/secureblue-cosign.pub`.
niri 26.04 comes from Fedora 45. The image builds, passes `bootc container lint` and
boots in QEMU (`test/host-boot/run.sh`) with its own kernel arguments and SELinux enforcing. That test boots the root
filesystem directly: bootc install, UEFI and the ISO are untested. `bootloader-update.service` fails there (no ESP).
Sway is still installed. The niri config is ported from the owner's, without noctalia and application launchers.

## Nested KVM: `nested=1` on the host (exception to secureblue hardening)
Requested by the project owner on 2026-12-21. secureblue sets `kvm-intel.nested=0` and `kvm-amd.nested=0` in
`/usr/lib/bootc/kargs.d/10-secureblue.toml`. The parameter is module-wide, so it cannot be scoped to one qube.
`host/build/allow-nested-kvm.sh` edits that file in place, because secureblue's audit and karg tool read it for defaults.

- Cost: any VM that sees VMX/SVM reaches KVM's nested code in the host kernel.
- Required mitigation: crosvm's default is `--nested mode=auto`, which exposes VMX/SVM. cellsd must always pass
  `mode=off`, or `mode=on` for `nested = true`. Tested on Intel: off hides VMX, on shows it. cellsd is not written yet.
- Still to record in THREAT_MODEL.md.

## VMM for app qubes: crosvm (provisional)
Tested: two sandboxed guests carry Wayland over virtio-gpu cross-domain, first windows after about 5 s.
Every device process has seccomp, no-new-privs, no capabilities and its own user namespace.

- The main process (vCPUs, VM control) has no seccomp filter. It needs its own user and a hardened systemd unit.
- The sandbox needs an empty directory; secureblue has no /var/empty, so use `--pivot-root /run/cells-empty`.
- `nix/crosvm-no-host-window.patch` stops guest scanouts from opening a window on the host.
- `nix/crosvm-no-virtio-wl.patch` drops the legacy virtio-wl device, a second path to the compositor.
- Fedora does not package crosvm: the host image must build it from pinned source.
- Cloud Hypervisor and QEMU rutabaga have not been compared.

## Exceptions to secureblue hardening for crosvm
Both tested on the real image: two sandboxed guests, no denials, and other programs still cannot create user namespaces.

- SELinux: secureblue's `harden_userns` denies user namespaces outside a list of domains. `host/selinux/cells_crosvm.cil`
  adds one domain, `cells_crosvm_t`, for /usr/bin/crosvm only. Its rules come from recorded denials. Access to
  `user_tmp_t` is too broad and goes away when qubes have their own runtime directory.
- seccomp: hardened_malloc calls getrandom, which crosvm's device filters kill. `nix/crosvm-allow-getrandom.patch`
  allows that one call; hardened_malloc stays on.

## Guest proxy: wayland-proxy-virtwl
Tested with foot. sommelier is marked broken in the pinned nixpkgs (failing for over a year).
Its `--tag` title prefix is applied inside the guest, so it is not trustworthy; `cells-wlproxy` labels windows instead.

## Restricted compositor access: security-context-v1
Tested on niri 26.04 with `cells-wlctx` (in `wlproxy/`): screencopy, data-control, virtual input, layer-shell and
session-lock are absent from the qube's socket and present on the normal one. niri's `-restricted` socket exists only
on its main branch.

## Host proxy: cells-wlproxy
Rust, one process per qube, between crosvm and the restricted socket. It decodes every message against the protocol
tables and disconnects a client on anything unknown or malformed. Tested in seconds by
`nix build .#checks.x86_64-linux.wlproxy` and on the real image, with a guest that claims another qube's name.

- Titles become `[qube] ...` and app_ids `cells.qube....`, including for windows that never set them.
- Qubes see 11 globals; no dmabuf, activation, shortcut inhibition, primary selection or capture.
- Clipboard and drag-and-drop are dropped both ways. That includes copy and paste between two windows of the same qube
  until the clipboard service exists.
- Not done: its own user, seccomp filter and SELinux domain. It runs as the session user for now.
- Popups and subsurfaces carry no label of their own.

## Guest kernel: own config on the latest stable kernel
`guest/kernel`, built by the flake: allnoconfig plus the options in `config`, 5.5 MB, no modules, no initrd. The build
fails if a requested option does not stick. No nftables yet, which sys-firewall will need.

## Fedora template: mkosi, `guest/build.sh fedora-minimal OUT`
Fedora 45, about 213 MB used of a 1 GB disk image. Packages are checked against the Fedora 45 key stored in the
template. Boots in 1.7 s in plain QEMU; on the host image its window and the test guest's are both up after 6 s.

- wayland-proxy-virtwl is not packaged in Fedora: `guest/proxy/Containerfile` builds it from a pinned commit, with
  dependencies pinned by an opam repository commit and its checksums.
- Package versions are not pinned: a rebuild takes current Fedora 45 updates.
- Known gaps: no Compose files, so dead keys do not work; the root image is used directly, not as a reflink copy.

## Phase 1 status (2026-12-21)
Passes in QEMU on the real host image, with SELinux and seccomp enforcing: a Fedora qube and a second guest that lies
about its name both open correctly labelled windows on niri. The nested check ran with the spike guest: hidden with
nesting off, visible with it on. Owed from phase 1: cells-wlproxy and crosvm's main process need their own users and
confinement (planned with cellsd), and the bootc install path is untested (phase 4).
