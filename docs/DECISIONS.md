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
  adds one domain, `cells_crosvm_t`, for /usr/bin/crosvm only. Its rules come from recorded denials. A VMM
  reaches `user_tmp_t` only as shared memory passed to it over its window socket.
- seccomp: hardened_malloc calls getrandom, which crosvm's device filters kill. `nix/crosvm-seccomp.patch`
  allows that one call; hardened_malloc stays on. It also allows `pipe` (pipe2 was allowed already) for the GPU device:
  without it the first paste in a qube killed the device and all windows of the qube.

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
- The proxy is the qube's clipboard: its programs share it, and neither the compositor nor other qubes see it.
  Drag-and-drop is dropped.
- Ctrl+Shift+C and Ctrl+Shift+V (`cellctl copy`, `cellctl paste`) move text between qubes: valid UTF-8 up to 1 MB,
  from and to the focused window's qube, deleted from the host after one paste.
- Answers to wl_display.sync are delivered last in their batch. wl-copy otherwise fails behind the guest proxy, which
  splits what the compositor sent together.
- It runs in its own SELinux domain, `cells_wlproxy_t` (`host/selinux/cells_wlproxy.cil`), entered when cells-wlctx
  execs it from the session. It may reach niri, make its two sockets, use shared memory for buffers, and write to the
  pipes that carry clipboard data and keep niri's restricted socket open. crosvm and QEMU may connect only to it, not
  to the session's other sockets. Once its sockets are open it also installs a seccomp allowlist for all its threads
  (`wlproxy/src/seccomp.rs`): other calls fail with EPERM, and a call from another architecture ends it. The list
  came from a host test with the filter only logging; the one call it found, ioctl(FIONBIO) in the clipboard, became
  fcntl, so no ioctl is allowed.
- It runs as a service, `cells-wlproxy@ID`, not in the desktop session: a dynamic user of its own per qube
  (`User=cells-wlID`; without a name per qube systemd gives every proxy the same one), the qube's category, no
  network and no capabilities. cells-wlctx stays in the session: it registers niri's restricted socket for the
  qube at `/run/cells/windows/NAME.up` and holds it open while the qube runs. That socket is `cells_compositor_t`,
  which only the proxy may use, so a VMM cannot reach niri past it. cellsd starts and stops the service.
- Popups and subsurfaces carry no label of their own.

## Guest kernel: own config on the latest stable kernel
`guest/kernel`, built by the flake: allnoconfig plus the options in `config`, 5.5 MB, no modules, no initrd. The build
fails if a requested option does not stick. No nftables yet, which sys-firewall will need.

## Fedora template: mkosi, `guest/build.sh fedora-minimal OUT`
Fedora 45, about 213 MB used of a 1 GB disk image. Packages are checked against the Fedora 45 key stored in the
template. Boots in 1.7 s in plain QEMU; on the host image its window and the test guest's are both up after 6 s.

- wayland-proxy-virtwl is not packaged in Fedora: `guest/proxy/Containerfile` builds it from a pinned commit, with
  dependencies pinned by an opam repository commit and its checksums.
- `nix/wayland-proxy-virtwl-pipe.patch`: pasting failed on a kernel without io_uring, which the guest kernel leaves out.
- Package versions are not pinned: a rebuild takes current Fedora 45 updates.
- Known gaps: no Compose files, so dead keys do not work; the root image is used directly, not as a reflink copy.

## Phase 1 status (2026-12-21)
Passes in QEMU on the real host image, with SELinux and seccomp enforcing: a Fedora qube and a second guest that lies
about its name both open correctly labelled windows on niri. The nested check ran with the spike guest: hidden with
nesting off, visible with it on. Owed from phase 1: cells-wlproxy and crosvm's main process need their own users and
confinement (planned with cellsd), and the bootc install path is untested (phase 4).
Since then: crosvm's main process runs as the qube's own user, in its own SELinux domain and category; cells-wlproxy
has its own SELinux domain, Landlock, a seccomp filter and a user of its own; installs and updates are tested
(`iso/test`).

## Qube network
`sys-net` (owns the network cards) - `sys-firewall` - app qubes. The host only switches frames.

- Host switch: `host/rootfs/usr/libexec/cells/net`, two bridges without addresses. nftables pins every port to its MAC and
  IPv4 and IPv6 addresses; app ports are isolated. `test/net/run.sh` checks it in network namespaces in seconds. Its
  spoofing and isolation checks were seen to fail with the protections removed.
- Network cards: a udev rule gives every PCI class 02 device to vfio-pci before its driver loads. NetworkManager is
  masked, so the host is offline by design. USB network adapters are not covered yet.
- DNS: qubes ask sys-firewall, which forwards to sys-net. Nothing else on sys-net answers them.
- Per-qube rules: the host replaces them over vsock (sys-firewall port 5000), all or nothing. A drop also cuts open
  connections. `test/net/guests.sh` tests the three guests as a chain in plain QEMU.
- Both network qubes start from a fresh copy of their template and run as the user `cells`.

## IPv6 in the qube network
- Addresses: private prefix fdce:1102:137::/48, subnet 0 between the network qubes, subnet 1 for app qubes.
  sys-firewall announces it and qubes make their own address by SLAAC from their MAC, so the host knows it beforehand
  and pins it like the IPv4 one. False neighbour announcements, router announcements and redirects from qubes are dropped.
- Way out: sys-firewall and sys-net each masquerade, as with IPv4. sys-net takes the address the network offers (SLAAC or
  DHCPv6). NAT66 is unusual, but keeps both protocols alike and works with any provider that gives a single /64.
- Programs that can choose use IPv4, because the qube's own IPv6 address is a private one.
- Firewall rules that name neither protocol ("tcp dport 25 drop") apply to both. Rules with `ip` or `icmp` apply to
  IPv4 only, with `ip6` or `icmpv6` to IPv6 only: to block a server, block both of its addresses.
- DNS is still asked over IPv4.
- Tested in an emulated VM with Ubuntu 24.04's kernel and systemd-networkd, with namespaces for qubes. On the host
  image with our own kernels and templates, a qube gets its address by SLAAC and a default route through sys-firewall
  (seen in a diagnostic boot), and the host test checks IPv6 on the lab network. The way out over IPv6 is not tested.

## Lab network
`bridge = true` adds a card on a third host bridge, `cells-lab`, for labs. Ports there are not isolated or pinned: any MAC,
address and protocol, IPv6 included, so nested VMs and a lab's own servers work. The host still has no address on it.
- `sys-bridge`, a small crosvm qube, only serves DHCP and IPv6 router advertisements (systemd-networkd). A qube, not dnsmasq on the host: the host
  parses no guest packets. It starts with the first qube that needs it.
- Fixed leases: qube ID is always 10.138.0.ID. Unknown MACs get an address from 10.138.1.0 up.
- IPv6 by SLAAC from the private prefix fdce:1102:138::/64. Templates make the address from the MAC: qube ID gets
  fdce:1102:138::ce:11ff:fe02:XX, where XX is ID in hexadecimal. sys-bridge is ::1.
- No router or DNS server is offered, and templates ignore them if another machine in the lab offers one. So a qube
  with `network` too keeps its way out through sys-firewall. Such a qube links both networks if its owner routes there.
- One lab network for all: every qube with `bridge = true` is in the same one.

## sys-net's VMM: Cloud Hypervisor 55
crosvm does not deliver MSI/MSI-X interrupts from a passed-through card, so the link never comes up; legacy interrupts
work. Tested with an emulated e1000e: Cloud Hypervisor and QEMU both work in the same setup. Cloud Hypervisor is Rust,
so it fits the rule for code that handles guest data. Fedora does not package it; the image builds a pinned commit.

- `nix/cloud-hypervisor-hardened-malloc.patch`: its helper threads may call getrandom, and mprotect without PROT_EXEC.
- systemd confines it: no capabilities, no new privileges, no namespaces, only the kvm, vfio and tun devices.
  It has no SELinux domain of its own yet (runs as unconfined_service_t).
- It warns that the legacy VFIO interface will be removed; move to iommufd.

## Phase 2 status (2026-12-21)
Passes in QEMU on the host image with SELinux and seccomp enforcing (`test/host-boot/run.sh`): work reaches the
internet and DNS through both qubes, cannot reach sys-net or a listening personal, and a new deny rule applies while it
runs. The host has no address and no route.

- Not tested: the real X550 and I226-V cards, Wi-Fi (no firmware or driver yet), suspend and resume.
- `cells_var_lib_t` carries the attributes of ordinary service data, so some confined system services may write qube
  disks. Tighten in phase 5.

## cellsd, cellctl and cells-agent
One Rust crate, `cellsd/`. Tested through `cellctl` on the host image, enforcing (`test/host-boot/probe.sh`, 22 checks).

- Definitions: `/etc/cells/qubes.d/NAME.toml`. Unknown keys are errors. A fixed `id` gives each qube its address, MAC and CID.
- cellsd (root) copies the template, makes the private volume, plugs in the network port and starts
  `cells-qube@NAME.service`, where crosvm runs as `cells-qID`, a host user per qube made at build time for ids 10 to 250. It owns only that qube's disks (0600)
  and, with the session, its window socket (0660, group cells-qID). sys-net and sys-firewall run as `cells`.
- `cellctl session`, started by niri, makes the restricted window sockets and shows questions, because only the session can
  reach the compositor. After login the filter process holds no privileged connection.
- Calls: guests connect to the host over vsock port 6000. The source is the connection's CID, set by the kernel. Policy in
  `/etc/cells/policy.d`, first match wins, default deny; any error in it denies everything. The host only copies bytes.
- `ask` uses swaynag on the overlay layer; closing it or 30 seconds without an answer means no.
- File copy lands in a new `~/Incoming/SOURCE-N`; names that escape or mislead are refused, links are not sent.
- Output of `cellctl run` is reduced to printable ASCII, so a qube cannot send escape codes to a host terminal.
- Shutdown: the host connects to vsock port 5002 in the qube, waits 20 s, then stops the unit.
- Private volumes are sparse 10 GB ext4 images, mounted at /rw, with /rw/home on /home. Not resizable yet.
- Root and private images still need the Btrfs subvolume and the copy-on-write measurement.

## Nested virtualisation needs its own guest kernel
A kernel without KVM hides VMX from programs even when the VMM offers it. Qubes with `nested = true` boot
`kernels/nested`, which has KVM; ordinary qubes do not carry that code. Tested: /dev/kvm exists in the nested qube.
The earlier check with the spike guest did not cover this. No hypervisor has been run inside a qube yet.

## Disposables for files and links, split SSH
- `cells-agent open FILE`: the file goes to a new disposable; when the viewer closes, the file comes back and replaces the
  original only if it changed (written next to it, then renamed). Up to 1 GB.
- `cells-agent open-url URL`: http and https only, checked on both sides.
- Default policy allows both to `@dispvm` without asking: the disposable sees only what it is given. The first qube
  marked `disposable_template` is the one used; a setting to choose it is still missing.
- Split SSH: `cells-agent ssh-proxy QUBE` makes `$XDG_RUNTIME_DIR/ssh-agent.sock`; every connection is a call to
  `cells.SshAgent` in QUBE, so `ask` asks for each use. Off unless a rule allows it.
- The minimal template has no browser or viewer: files open in `less` in a terminal until fedora-work exists.

## Phase 3 status (2026-12-21)
Passes on the host image with SELinux and seccomp enforcing: 33 checks through cellctl, covering lifecycle, policy and
questions, file copy, secure clipboard, disposables, open in disposable, split SSH, private volumes and cleanup.
Not done: per-qube firewall rules from qube definitions (the mechanism exists), a separate host user per qube,
resizing private volumes, the remaining cellctl verbs (create, clone, set-netvm, set-label).
Since then all of these exist and are in the host test.

## Templates
`guest/build.sh NAME OUT` for every template; `guest/mkosi/common` and `guest/mkosi/app` are shared. Images are sparse,
4 GB, with root copies made per start.

| Template | Content | Used |
|---|---|---|
| fedora-minimal | foot, clipboard tools, ssh client | 232 MB |
| fedora-work | plus Firefox and GNOME Text Editor | 1.2 GB |
| fedora-dvm | plus Firefox, Evince and Loupe: the base of disposables | 1.4 GB |
| debian-minimal | Debian 13, same programs as fedora-minimal | 185 MB |
| sys-net, sys-firewall | network only | 155 MB |

- Debian templates get the agent and guest proxy built on Debian (`guest/Containerfile.debian`), because glibc differs.
  Packages are checked against the Debian archive keyring taken from the pinned Debian image.
- `/usr/lib/cells/open` starts the default application itself and waits for it; Firefox gets `--new-instance
  --wait-for-browser`, so the disposable lives exactly as long as the window.
- Tested on the host image: a Debian qube shows a window, and a link opens in Firefox in a disposable that ends when the
  window closes. Firefox and the other programs are not otherwise tested.

## Templates ship inside the host image
The host has no network, so it cannot pull templates at first boot without going through sys-net. They are in
`/usr/share/cells/templates` as zstd images (about 1.3 GB), with the guest kernels in `/usr/lib/cells/kernels`.
`host/build.sh` builds kernels, templates and the image. The image is 9.3 GB uncompressed.

`cells-firstboot.service` (on every boot, quick when there is nothing to do): a Btrfs subvolume for `/var/lib/cells` if
/var is Btrfs and the directory is empty, templates unpacked when missing or older than the image's, and the standard
qubes `work` and `default-dvm` on the very first boot only, never over existing definitions. Tested on the ext4 test
disk; the Btrfs path is not tested yet.

## Where the host image comes from: local, for now
The owner chose no registry for now (2026-12-21). Installed systems take updates from `localhost/cells-host` in the host's
own container storage, which accepts it only with a signature from `/usr/share/pki/containers/cells.pub`. To update:
build and sign the image elsewhere, bring it over as an archive, load it into the host's storage, then
`bootc switch --transport containers-storage localhost/cells-host:TAG`. A registry can replace this later.

## Installer ISO and qcow2 (phase 4)
`iso/build-in-vm.sh IMAGE INSTALLER OUT`: builds both rootless. image-builder needs root, so it runs as root inside a
throwaway Fedora Cloud VM (image checked against Fedora's signed CHECKSUM); nothing runs as root on the build machine.

- ISO: image-builder's `generic-iso` from `iso/installer`, which is official Fedora bootc 45 plus Anaconda, after the
  upstream example. The host image rides inside it unchanged (`--bootc-installer-payload-ref`): installing needs no
  network. bootc-image-builder has moved into osbuild/image-builder; its legacy `anaconda-iso` refuses secureblue
  (it looks up installer packages by the os-release ID, and has none for "secureblue").
- The image in the ISO is not signed: image-builder must convert it, which a signature forbids. Trust in the ISO comes
  from its checksum, as with any installer. The installed system accepts updates only signed.
- qcow2: `bootc install to-disk --via-loopback` from the image signed in local storage. image-builder strips signatures
  when it copies, and the policy then rightly refuses the image.
- Signing: cosign key pair in `out/keys` (not in git; no password yet). Local container storage accepts only
  `localhost/cells-host` signed with `/usr/share/pki/containers/cells.pub`. Per-image scopes are not valid for that
  transport, so the rule covers all local images: the host runs no other containers. secureblue keeps its policy in
  `/usr/share/containers/policy.json`; the build fails if the edited policy does not load.
- Tested (`iso/test/install.sh`): the test ISO installs unattended under UEFI onto a blank disk in about 4 minutes; the
  installed system and the qcow2 boot and report the same state: SELinux enforcing, Btrfs subvolume for qubes, eight
  templates, standard qubes, cellsd and both network qubes active, nested on, no host address.
- Known, harmless: `systemd-remount-fs` fails on the installed system (bootc's composefs root cannot be remounted), and
  `efi.automount` on the qcow2. `bootc status` does not name the image in the report yet. QEMU crashes on exit in
  its EGL code; it does not affect the guests.
- The interactive installer was driven by hand in QEMU on 2026-12-24, with no network card and an encrypted disk: it
  installs, a USB keyboard answers the unlock prompt, niri starts, and `work` opens a window. It found two faults that
  the unattended test could not see:
  - Anaconda counts every bootc source as needing a network, even one on the ISO, so without a network its summary
    never let the installation begin. `iso/installer/anaconda.conf` hides that item.
  - The installer's user was not in `cells-desktop`, so cellsd refused it. `firstboot` now adds the administrators
    (`wheel`) once, before anyone can log in. They could already do it as root. The install test checks it.
- Not tested: real UEFI firmware, Secure Boot.

## Managing qubes and their firewall rules
`cellctl create`, `clone`, `set` (label, network, memory, vcpus, nested, autostart, template), `set-label`, `set-netvm`,
`firewall` and `remove`. cellsd writes the definition atomically after checking it reads back. Labels apply at once;
other settings at the next start. `remove` keeps the qube's home under a new name. `clone` refuses a running qube.

Firewall rules live in the definition (`firewall = ["tcp dport 25 drop"]`). Each must be one nftables rule ending in
accept, drop or reject, from a small character set; cellsd prefixes it with the qube's address and sends all rules to
sys-firewall at start, after every change and every 30 seconds (sys-firewall forgets them when it restarts).
Tested: 51 checks, including a rule that cuts work off from one address while it runs.

## Standalone qubes
`standalone = true` with `iso = "FILE"` (in /var/lib/cells/isos): a full VM with its own sparse disk (`disk_gb`, 64 by
default) and UEFI variables, run by QEMU (q35, OVMF), because crosvm boots neither ISOs nor UEFI installers. As the
design allows. QEMU runs as the qube's own host user with `-sandbox on` (no spawning, no privilege changes), VMX/SVM
hidden unless `nested = true`. Its screen is QEMU's SDL window with GL rendered by Mesa llvmpipe, connected to the qube's filtered window
socket, so it carries the qube's label and border. GTK was tried first: its image loaders start helper processes,
which the sandbox forbids, and it crashed. `cellctl stop` presses the ACPI power button through QEMU's control socket,
then insists after 20 s. No agent, so nothing can be run in it from the host. `iommu = true` (standalone only) adds an
emulated Intel IOMMU with interrupt remapping (`kernel-irqchip=split`) before every PCI device, and makes the qube's
cards Intel e1000e instead of virtio: a hypervisor inside, such as Qubes OS, can then pass its card to its own
sys-net. Both are emulated; no host device is passed through. The host test checks that QEMU gets them, not what the
guest does with them, since nothing runs in it to ask. QEMU is C and parses guest data: it is
used only for standalone qubes, and runs in its own SELinux domain, `cells_qemu_t` (`host/selinux/cells_qemu.cil`).
It enters it only when cells' service starts `qemu_exec_t`, so no other use of QEMU changes. The domain may use
/dev/kvm, its own files under /run/cells and /var/lib/cells, the desktop's Wayland socket, and shared memory for the
screen. It may map writable executable memory (Mesa, below). The rules came from a boot of the test image with only
this domain in logging mode (`PERMISSIVE=cells_qemu_t`); the test then passes enforcing with no denials.
Tested with Alpine's virt ISO; a Qubes OS 4.3 install (three levels of virtualisation in QEMU) is on the real hardware
checklist.

## Confining the VMM processes
crosvm confines its devices (minijail: namespaces and seccomp), but its main process had no filter. systemd adds one to
cells-qube@ and cells-sys@: no @clock, @cpu-emulation, @debug, @module, @obsolete, @raw-io, @reboot or @swap calls,
native architecture only, no writable executable memory, no realtime, no setuid files, only Unix, IP, netlink and
vsock sockets. systemd's Protect* options are not used on qubes: they add mounts, which minijail cannot bind into
its jails, and the kernel refuses a fresh /proc while parts of /proc are mounted over. SDL in standalone qubes draws in
Until 2026-12-23 the network qubes' unit (cells-sys@) had these lines after its [Install] header, where systemd
ignores them, so sys-net, sys-firewall and sys-usb ran without them; the host test now checks that they apply.
Standalone qubes run in cells-standalone@ instead: QEMU needs no namespaces or capabilities, so it gets no capabilities,
no new privileges, only /dev/kvm and /dev/net/tun, and the Protect* options, but writable executable memory stays
allowed, because Mesa's software rendering (llvmpipe) crashes without it. The display is `-display sdl,gl=on` with
`GALLIUM_DRIVER=llvmpipe LIBGL_ALWAYS_SOFTWARE=1`, so the window is rendered by Mesa's synthetic llvmpipe driver, with
no host GPU. Tried on 2026-12-23, without the GPU: `SDL_RENDER_DRIVER=software` still presents the window through GL
under Wayland, so Mesa's llvmpipe compiles code and QEMU crashes on the execmem denial; softpipe with `DRAW_USE_LLVM=0`
no longer needs it, but SDL then shows no window at all, silently. Closing the gap needs another way to show the screen
(a viewer outside QEMU).
cells-wlproxy restricts itself with Landlock once its sockets are open: no file access at all, no new privileges.
cells-wlproxy has its own SELinux domain too (above). A domain change on exec closes every inherited file the new domain
may not use, without a log entry: here that was the pipe that keeps niri's restricted socket open, and no window
appeared. `PERMISSIVE=` boots therefore also turn off dontaudit rules, so such denials are logged.

## An SELinux category per qube
As sVirt does for libvirt: qube ID runs as `cells_crosvm_t:s0:cID`, or `cells_qemu_t:s0:cID` for a standalone qube,
and cellsd gives its disks and UEFI variables (`cells_image_t`) and window socket (`cells_window_t`) the same category
at every start. sys-firewall has category 2, sys-bridge 3, sys-net 4, sys-usb 5; qube ids start at 10. One category is enough, because
running qubes never share an id. `/usr/libexec/cells/qube` sets the type and level with runcon and the qube does not
start if that fails. Shared files stay at `s0` (kernels, templates, ISOs): a VMM may read them, not change them.
- Fedora checks categories only for types with the attribute `mcs_constrained_type`. Without it nothing is enforced.
- Disks at rest are `cells_var_lib_t`, which no VMM may open, so a missing or reset label fails closed.
- Disk types (`cells_var_lib_t`, `cells_image_t`, `cells_iso_t`) lack `non_security_file_type`: Fedora lets abrt,
  chronyc, rpmdb and D-Bus write any such file, and Samba, FTP, glusterd and rsync behind booleans. They keep
  `non_auth_file_type`, which systemd-tmpfiles needs, and `cells_var_lib_t` keeps `mountpoint`: without it systemd
  cannot bind-mount its folders for units with `ReadWritePaths=`, and no qube starts. The host test asks the policy whether abrt and chronyc may write
  work's disk.
- The host boot test runs a stand-in with crosvm's label, as root, against its own disk, another qube's and one at rest.
- Installer ISOs are `cells_iso_t`, read only for QEMU. An ISO moved in with `mv` keeps its old label: copy it in, or
  run `restorecon` on it.
- sys-net and sys-usb both run as user `cells`, so only SELinux keeps each from the other's devices. Before each
  starts, `sys-label` (root) gives its disk and the VFIO groups of its own devices (network cards, USB controllers)
  its category, and its Cloud Hypervisor runs at that level; `cells_ch_t` is MCS-constrained. A VFIO group opens only
  once, so the host test asks the loaded policy (/sys/fs/selinux/access) instead of trying to open sys-net's card.
  It asks for read and write: Fedora's categories constrain those (and ioctl) for devices, not open alone.

## Expected SELinux denials
A boot of the host image logs a few denials that are not about cells. The host boot test lists them exactly
(`test/host-boot/export.sh`) and fails on any other. They are refused, not allowed: allowing them would give base
services more rights and gain nothing.

- `tuned` asks bootc at start whether it has `loader-entries set-options-for-source`. bootc first tests whether it may
  set labels (`chcon`), then tries to label a copy of itself `install_exec_t`, and may do neither. tuned must not gain
  bootc's rights.
- `tuned-ppd` tries to write Python's cache under `/usr`, which is read-only on an installed system anyway.
- systemd looks at unbound's `root.key` link for a start condition of secureblue's. The host has no network,
  so it needs no DNSSEC key.
- `unshare`, by the test itself: programs may not make user namespaces. The test needs this one in the log, as proof
  that it read the log.

## Audio
The host owns audio (the build prompt), so a qube's sound must reach the desktop's PipeWire through something cells
controls, in Rust and sandboxed. crosvm's own virtio-snd offers only the null, file and cras (ChromeOS) backends, none
for PipeWire. It can also take a sound device served by a vhost-user process: rust-vmm's `vhost-device-sound`, in
Rust, with a PipeWire backend. Fedora packages its source crates (0.3.0), not a binary, so the image builds it from
them offline, with only the PipeWire backend: it links libpipewire and nothing for ALSA or GStreamer. The build stage
drops the crate's test-only dependencies (as Fedora's packaging does), installs the unused backends' crates so cargo
can resolve, and installs doc files, which one crate includes at compile time. App and nested guest kernels have
virtio-snd (`guest/kernel/config.sound`); network and USB qubes' kernels do not. Templates have PipeWire, WirePlumber
and its PulseAudio server; the qube's login session starts them on demand. vhost-device-sound always offered a capture stream; a patch
(`nix/vhost-device-sound-capture.patch`) offers it only with `--capture`, so a qube without a microphone setting has a
playback-only card and its backend never asks PipeWire to record. `audio = true` (template qubes; standalone ones run QEMU) gives a qube a virtio-snd card through crosvm's
`--vhost-user type=sound`, with `max-queue-size=64`: vhost-device-sound refuses larger queues, and crashed on crosvm's
default. Its backend, `cells-sound@ID`, runs as a dynamic user of its own per qube (`cells-sndID`), at the qube's
category (`cells_sound_t`), with no network. It reaches the desktop's PipeWire through a relay in the session,
`cellctl sound-relay` (`cells::sound`), which moves bytes and file descriptors between `/run/cells/sound/NAME.pw` and
PipeWire's socket without parsing them. pw-container's restricted sockets were tried first: in the test session it
never started its command. So the backend has an ordinary PipeWire client's rights, as Qubes' audio daemon does
(THREAT_MODEL.md). `microphone = true` (needs audio) starts it with `--capture`; otherwise the card cannot record.
PipeWire's request for realtime priority goes over the system bus to rtkit: refused, not logged, and the backend runs
at normal priority. The qube's user is in group audio: its session has no seat to get /dev/snd from. The host test
gives the test desktop a null sink, plays noise in personal once its PipeWire has an output, and checks that the
stream runs in the desktop's PipeWire.

## USB input proxy
Keyboards, mice and tablets on sys-usb's controllers work on the host desktop, as Qubes' input proxy does it.
sys-usb's kernel has HID and evdev for this, and no other class drivers. Its agent (`cells-agent input-events`, as
`cells.InputEvents`) grabs each such device and sends fixed 16-byte records: device added with its kind, event, removed
(`cells::input`); tablets are scaled to one range there. cellsd passes the stream, unread, to `cells-input`, which
systemd starts for it (`cells-input.socket`): user `cells-input`, no network, only /dev/uinput (a udev rule gives it
that group), its own SELinux domain. It checks every record: a keyboard sends only keys 1 to 248, a mouse only its
buttons, motion and wheels, a tablet only X, Y and buttons, values clamped, at most 2000 events a second per device.
Before it uses a new device it asks cellsd through a socket only its group can reach; cellsd answers from
`/etc/cells/input.conf`: `keyboard = ask` (the host's prompt, as the owner chose: a fake keyboard can type commands),
`mouse = allow`, `tablet = allow`. The host test gives sys-usb's controller an emulated keyboard and mouse, allows the
keyboard and refuses the mouse in its input.conf (so no prompt meets the probe's other questions), and checks that
Shift presses injected through QEMU reach the host's virtual keyboard. A socket unit's listening socket gets its
service's SELinux label, so systemd (`init_t`) must be allowed to make it and its file in /run/cells.

## Files between the host and qubes
`cellctl copy-to QUBE FILE...` puts host files into the qube's `~/Incoming/host-N` through its own file-copy
receiver, which checks every name. `cellctl copy-from QUBE PATH` fetches one file: the qube's `cells.HostSend`
answers `ok` and the bytes; cellsd passes at most 1 GiB to cellctl unread, and cellctl writes it as a new file of mode
0600 in `~/QubeIncoming/QUBE/`, named from the last part of the path the host's user typed, never from anything the
qube sent, and never over an existing file. Only the host's user starts either; a qube cannot push a file to the host.
Both are policy services, `cells.HostCopyTo` (host to a qube) and `cells.HostCopyFrom` (a qube to the host), ask by
default. They are the only services that may involve the host, and only through rules that name the service and
`host` itself: a `*` service and `@anyvm` never match it. The control socket's `call` used to reach any service of a
qube as the host, so it would have gone around this; it now reaches only `cells.Shell` (cellctl run). The host test
copies both ways with work, is refused by vault, and checks the name and `call`.

## Random MACs in sys-net
Checked: the passed-through card comes up with a random address (3e:27:70:26:6b:17), not its own (52:54:00:12:34:56).
sys-net logs both at boot.

## Updates from a signed directory
An OCI archive cannot hold sigstore signatures, so an update travels as a `dir:` copy, signed with
`--sign-identity localhost/cells-host:TAG` (a directory has no registry name). secureblue's policy rejects every
`dir:` source; ours replaces that with the same rule as local storage, so an unsigned or foreign image is refused when
it is copied in. bootc must run in install_t, which it enters when an administrator's shell or systemd starts it.
`iso/test/update.sh out` checks it all in QEMU: unsigned refused, signed switched to, the next boot runs it, enforcing.

## Growing a private volume
`private_gb` (10 by default) sizes a qube's private volume. Raising it grows the file and its ext4 file system on the
host, offline, at the next start (e2fsck, then resize2fs); lowering it does nothing, so no home is ever cut short.

## Desktop shell and launcher
Noctalia (Fedora's own package, as CachyOS's niri edition uses) gives the bar, launcher, control center, notifications
and on-screen display. System defaults are in /etc/xdg/noctalia/cells.toml: offline mode, no weather, location,
telemetry, calendar or currency rates, and no colour templates (they write other programs' configs, niri's included).
The launcher lists every qube's programs: each template's menu entries and icons are collected when the template is
built (guest/mkosi/app/mkosi.finalize) and shipped in /usr/share/cells/apps; nothing comes from a running qube.
`cellctl session` writes an entry per program of each qube (`[work] Firefox`), per program of each disposable
template (`[dispvm] Firefox`, or `[dispvm NAME]` when there are several) and per standalone qube, and hides the host's
own programs except Noctalia's settings. An entry runs `cellctl launch QUBE TEMPLATE APP`: cellctl takes the command
from the manifest, so no command line from a template is ever written into a host file. swaylock stays the locker.

## sys-usb and the devices icon
As in Qubes: sys-usb owns USB controllers, and lends their devices to qubes over USB/IP. The host lists only what
`/etc/cells/sys-usb.conf` names (PCI addresses, or `all`); without that file sys-usb does not start. Qubes takes every
controller and runs an input proxy for USB keyboards and mice; cells has no input proxy yet, so a keyboard on a listed
controller would stop working on the host. `usb-claim` (root, before sys-usb) unbinds the listed controllers and gives
them to vfio-pci, refusing one whose IOMMU group holds anything else. Cloud Hypervisor runs sys-usb, as sys-net,
with a hybrid vsock (a Unix socket on the host) for cellsd to reach its agent. sys-usb's kernel has host controllers
and usbip-host and no class drivers: a device is never used there, only lent.
Lending uses the kernel's own USB/IP, as Qubes does, with no daemon on either side: sys-usb binds the device to
usbip-host and writes its end of the connection into `usbip_sockfd`; the target qube writes its end into
`vhci_hcd.0/attach`. cellsd splices the two vsock streams and never parses what passes. Detaching ends the
connection; both kernels let go, and sys-usb gives the device back to the usb driver.
Everything sys-usb says (bus ids, ids, names) is checked and cut to safe characters in cellsd (src/usb.rs) before
cellctl or the tray sees it. The tray (cells-tray, ksni) is the devices icon in Noctalia's bar: a submenu per device,
"Attach to" each qube, a check against the one that has it, and Detach.
Fedora builds the USB host drivers into the kernel, so the host binds every controller when the bus is scanned.
Hiding them then (`pci-stub.ids=` on the kernel command line) was tried and dropped: a USB keyboard or FIDO2 token
on them could no longer answer the disk's unlock prompt. Instead the initramfs hands them over once the root file
system is unlocked and mounted: a dracut module (`90cells-usb`, pre-pivot) runs `usb-claim --stub /sysroot`, which
gives the listed controllers to pci-stub (built into the kernel, so no module is needed there); after boot usb-claim
moves them to vfio-pci. The image rebuilds the initramfs with the base image's own recorded dracut arguments plus
this module. Gap: a device plugged in at boot meets the host's USB stack until the end of the initramfs. The host
test has no encrypted root; it checks from the journal that the host's driver had the controller in the
initramfs and that pci-stub took it there, before the switch to the real root.

## Cloud Hypervisor in its own SELinux domain
`host/selinux/cells_ch.cil`: `/usr/bin/cloud-hypervisor` runs as `cells_ch_t`, entered from the unit's script. Its rules
come from a boot with the domain in logging mode: KVM, VFIO devices, the tap, its disk and socket in
`/var/lib/cells/run/sys`, and the journal. The units set NoNewPrivileges, so the policy allows `nnp_transition` into
this domain only. The host boot test checks that Cloud Hypervisor runs as `cells_ch_t`, with no denials.

## Shared folders: SFTP through cellsd
`cells-agent mount QUBE [--read-only]` mounts QUBE's `~/Shared` at `~/Shared/QUBE`. sshfs in passive mode speaks SFTP on
its standard input and output, which are a cellsd call to `cells.Sftp` or `cells.SftpRead` in QUBE; there,
OpenSSH's sftp-server serves `~/Shared`, with `-R` for read only. The host only passes bytes and the policy decides,
default deny. Chosen over NFS or SMB in a storage qube (needs app qubes to reach each other on the network) and over
virtio-fs from the host (the host would parse guest file requests). Tested: read and write, read only refused by the
storage qube, no share without a rule.

- openssh-server is in the app templates only for sftp-server. Every sshd unit is masked and qubes boot with
  `systemd.ssh_auto=no`; the test checks that nothing listens on port 22.
- sftp-server starts in `~/Shared` but is not confined to it: use a qube made for sharing.
