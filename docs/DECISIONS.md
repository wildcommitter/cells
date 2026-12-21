# Decisions

Evidence was checked on 2026-12-21. "Tested" means seen in the QEMU spike (`nix run .#spike-display -- DIR`).

## Host base: secureblue `sericea-main-hardened`
secureblue has no niri recipe. Its Sway image is the smallest Wayland desktop it ships.
Pinned by digest in `host/Containerfile`. The image has not been built yet.

## Nested KVM: `nested=1` on the host (exception to secureblue hardening)
Requested by the project owner on 2026-12-21. secureblue sets `kvm-intel.nested=0` and `kvm-amd.nested=0` in
`/usr/lib/bootc/kargs.d/10-secureblue.toml`. The parameter is module-wide, so it cannot be scoped to one qube.
`host/build/allow-nested-kvm.sh` edits that file in place, because secureblue's audit and karg tool read it for defaults.

- Cost: any VM that sees VMX/SVM reaches KVM's nested code in the host kernel.
- Required mitigation, not implemented yet: hide the vmx/svm CPU flag from every qube without `nested = true`,
  and gate it with the "Nested" acceptance test.
- Still to record in THREAT_MODEL.md.

## VMM for app qubes: crosvm (provisional)
Tested: boots a guest and carries Wayland over virtio-gpu cross-domain. The spike ran with `--disable-sandbox`;
the minijail sandbox must work before this is final. Cloud Hypervisor and QEMU rutabaga have not been compared.
Known issue: the virtual display opens an extra "crosvm" window on the host, even with `hidden=true`.

## Guest proxy: wayland-proxy-virtwl
Tested with foot. sommelier is marked broken in the pinned nixpkgs (failing for over a year).
Its `--tag` title prefix is applied inside the guest, so it is not trustworthy; the host wlproxy must do it.

## Restricted compositor access: security-context-v1
Tested on niri 26.04 with `cells-wlctx` (in `wlproxy/`): screencopy, data-control, virtual input, layer-shell and
session-lock are absent from the qube's socket and present on the normal one. niri's `-restricted` socket exists only
on its main branch.
Still offered to qubes, for wlproxy to filter: keyboard-shortcuts-inhibit, drm-lease, xdg-foreign, idle-inhibit,
primary selection and the ordinary clipboard.
