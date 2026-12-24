# Installing and updating cells

## Build
Everything is rootless and runs from the repository root. Needs Nix with flakes, podman, QEMU and about 60 GB free.
The flake wraps the steps below: `nix run .#build-templates`, `nix run .#build-host`, `nix run .#build-iso`, and
`nix run .#test` for the tests. `nix flake check` runs the unit tests and the fast Wayland filter test. Steps that
need podman or a VM are apps, not sandboxed builds: their output depends on the network and is not reproducible.

1. Kernels, templates and the host image: `host/build.sh out` (about an hour the first time).
2. Installer image: `podman build -t localhost/cells-installer:dev iso/installer`.
3. Signing key, once: `cd out/keys && cosign generate-key-pair`. Copy `cosign.pub` to
   `host/rootfs/usr/share/pki/containers/cells.pub` and rebuild the host image. Keep `cosign.key` offline, with a password.
4. A Fedora Cloud image for the builder VM, checked against Fedora's signed CHECKSUM:
   download `Fedora-Cloud-Base-Generic-45-*.qcow2` and `Fedora-Cloud-45-*-CHECKSUM` into `out/builder`, then
   `gpg --verify` the CHECKSUM with the Fedora 45 key and `sha256sum -c` the image.
5. ISO and qcow2: `iso/build-in-vm.sh localhost/cells-host:dev localhost/cells-installer:dev out`.
   They land in `out/iso/out/`.

## Install
Write the ISO to a USB stick, boot it and follow Anaconda. It installs from the ISO itself; no network is needed, and
the host never gets one. Anaconda still shows a network screen first: set the host's name there if you like, and press
Continue. Keep the automatic layout, which is Btrfs, and turn on "Encrypt my data". Leave root disabled and create your
user as an administrator. Anaconda calls itself pre-release here; that is expected.

The first boot gives the administrators made here control of qubes (the group `cells-desktop`). For a user made later:
`run0 -i usermod -aG cells-desktop NAME`, then log in again.

On first boot cells unpacks its templates and defines `work` and `default-dvm`; `sys-net` takes every network card.

After the first login, as secureblue recommends: `ujust setup-usbguard` with your keyboard and mouse plugged in, and
consider `nosmt=force` (see THREAT_MODEL.md). Then run `ujust audit-secureblue`; THREAT_MODEL.md explains the findings
that are expected on cells.

Before you install on the real machine, read `REAL_HARDWARE.md`: some things can only be checked there.

## Use
- `cellctl list`, `cellctl start NAME`, `cellctl stop NAME`, `cellctl run NAME COMMAND`.
- New qube: write `/etc/cells/qubes.d/NAME.toml` (id, template, label; network and nested are off unless set).
- Firewall: `cellctl firewall NAME 'RULE'...`. A rule with `ip` covers IPv4 only: add one with `ip6` for a server's other address.
- Lab: `cellctl set-bridge NAME on` adds a card on the lab network at the next start; `cellctl create NAME TEMPLATE red
  bridge=on` makes a new qube with one. Qube ID gets 10.138.0.ID by DHCP, also standalone qubes. Other machines in the
  lab, such as VMs inside a qube, get an address from 10.138.1.0 up. All also get IPv6 by SLAAC (fdce:1102:138::/64).
- Policy: `/etc/cells/policy.d/*.policy`, first match wins, anything not listed is denied.
- Copy between qubes: Ctrl+Shift+C in the source window, Ctrl+Shift+V in the target window.
- In qubes: `cells-agent copy QUBE FILE`, `cells-agent open FILE` (in a disposable), `cells-agent open-url URL`,
  `cells-agent ssh-proxy QUBE` (split SSH; needs a policy rule), and `cells-agent mount QUBE [--read-only]` for a
  shared folder (QUBE's `~/Shared` at `~/Shared/QUBE`; needs a rule for `cells.Sftp` or `cells.SftpRead`; unmount with
  `fusermount3 -u`). Use a qube made for sharing as QUBE.

## Update
The host has no network and no registry (by choice, for now). Updates come as signed image files:

1. On the build machine: rebuild with `host/build.sh out NEWTAG`, then save it signed, into a directory (an OCI
   archive cannot hold sigstore signatures, and a directory has no registry name, so the signature is told its name):
   `skopeo copy --sign-by-sigstore-private-key out/keys/cosign.key --sign-identity localhost/cells-host:NEWTAG containers-storage:localhost/cells-host:NEWTAG dir:cells-NEWTAG`
   (the key has no passphrase: add `--sign-passphrase-file` with an empty file if skopeo asks).
2. Bring the `cells-NEWTAG` directory to the cells host, for example as a tar file on a USB stick.
3. On the host, as root: `skopeo copy dir:cells-NEWTAG containers-storage:localhost/cells-host:NEWTAG`, then
   `bootc switch --transport containers-storage localhost/cells-host:NEWTAG` and reboot. The policy refuses images
   that are not signed with your key. `bootc rollback` returns to the previous image.

Tested end to end by `iso/test/update.sh out`: an unsigned copy of the same image is refused, the signed one is
switched to, and the next boot runs it.
