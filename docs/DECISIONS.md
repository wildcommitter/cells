# Decisions

Evidence was checked on 2026-12-21. "Tested" means seen in the QEMU spike (`nix run .#spike-display -- DIR`).

## Host base: secureblue `sericea-main-hardened`
secureblue has no niri recipe. Its Sway image is the smallest Wayland desktop it ships.
Pinned by digest in `host/Containerfile`; signature checked with cosign against `host/secureblue-cosign.pub`.
niri 26.04 comes from Fedora 45. The image builds and passes `bootc container lint`; it has not been booted yet.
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
- The sandbox needs unprivileged user namespaces. Not tested on secureblue, which may restrict them.
- The sandbox needs an empty directory; secureblue has no /var/empty, so use `--pivot-root /run/cells-empty`.
- `nix/crosvm-no-host-window.patch` stops guest scanouts from opening a window on the host.
- `--wayland-sock` also adds a legacy virtio-wl device, a second path to the compositor. To remove.
- Fedora does not package crosvm: the host image must build it from pinned source.
- Cloud Hypervisor and QEMU rutabaga have not been compared.

## Guest proxy: wayland-proxy-virtwl
Tested with foot. sommelier is marked broken in the pinned nixpkgs (failing for over a year).
Its `--tag` title prefix is applied inside the guest, so it is not trustworthy; the host wlproxy must do it.

## Restricted compositor access: security-context-v1
Tested on niri 26.04 with `cells-wlctx` (in `wlproxy/`): screencopy, data-control, virtual input, layer-shell and
session-lock are absent from the qube's socket and present on the normal one. niri's `-restricted` socket exists only
on its main branch.
Still offered to qubes, for wlproxy to filter: keyboard-shortcuts-inhibit, drm-lease, xdg-foreign, idle-inhibit,
primary selection and the ordinary clipboard.
