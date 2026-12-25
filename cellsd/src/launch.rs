//! How a qube definition becomes a crosvm command line, and which files belong to it.
use std::path::{Path, PathBuf};

use crate::qube::{address, cid, lab_mac, lab_tap, mac, tap, Qube};

pub struct Paths {
    pub templates: PathBuf,
    pub run: PathBuf,
    pub private: PathBuf,
    pub kernels: PathBuf,
    pub windows: PathBuf,
    pub isos: PathBuf,
    pub sound: PathBuf,
}

impl Default for Paths {
    fn default() -> Self {
        Paths {
            templates: "/var/lib/cells/templates".into(),
            run: "/var/lib/cells/run".into(),
            private: "/var/lib/cells/private".into(),
            kernels: "/usr/lib/cells/kernels".into(),
            windows: "/run/cells/windows".into(),
            isos: "/var/lib/cells/isos".into(),
            sound: "/run/cells/sound".into(),
        }
    }
}

impl Paths {
    /// QEMU's control socket for a standalone qube, in a directory only its user can enter.
    pub fn qmp(&self, id: u8) -> PathBuf {
        self.windows.parent().unwrap_or(Path::new("/run/cells")).join(format!("q{id}")).join("qmp.sock")
    }
    pub fn template(&self, qube: &Qube) -> PathBuf {
        self.templates.join(format!("{}.raw", qube.template))
    }
    /// A copy of the template, made at every start and deleted at shutdown.
    pub fn root(&self, name: &str) -> PathBuf {
        self.run.join(format!("{name}.img"))
    }
    /// /home of the qube. Kept, except for disposables, whose volume lives next to the root copy.
    pub fn private(&self, name: &str, disposable: bool) -> PathBuf {
        if disposable {
            self.run.join(format!("{name}-private.img"))
        } else {
            self.private.join(format!("{name}.img"))
        }
    }
    /// UEFI variables of a standalone qube, next to its disk.
    pub fn vars(&self, name: &str) -> PathBuf {
        self.private.join(format!("{name}.vars"))
    }
    pub fn window(&self, name: &str) -> PathBuf {
        self.windows.join(name)
    }
    /// The restricted socket that cells-wlctx registers with niri for the qube. Only its proxy may connect to it.
    pub fn compositor(&self, name: &str) -> PathBuf {
        self.windows.join(format!("{name}.up"))
    }
    pub fn clipboard(&self, name: &str) -> PathBuf {
        self.windows.join(format!("{name}.clipboard"))
    }
    /// The session's relay to PipeWire for the qube's sound backend (cells::sound).
    pub fn sound_relay(&self, name: &str) -> PathBuf {
        self.sound.join(format!("{name}.pw"))
    }
    /// The vhost-user socket of the qube's sound backend (cells-sound@ID), which crosvm connects to.
    pub fn sound_device(&self, id: u8) -> PathBuf {
        self.sound.join(format!("q{id}.vhost"))
    }
}

pub const OVMF_CODE: &str = "/usr/share/edk2/ovmf/OVMF_CODE_4M.qcow2";
pub const OVMF_VARS: &str = "/usr/share/edk2/ovmf/OVMF_VARS_4M.qcow2";

/// SELinux labels of a crosvm or standalone qube: one category per qube, its id. The process gets the same one in
/// /usr/libexec/cells/qube, so SELinux keeps a VMM away from every other qube's disks and window socket.
/// Ids are unique among running qubes and start at 10; sys-firewall uses category 2, sys-bridge 3.
pub fn image_label(id: u8) -> String {
    format!("system_u:object_r:cells_image_t:s0:c{id}")
}
pub fn window_label(id: u8) -> String {
    format!("system_u:object_r:cells_window_t:s0:c{id}")
}
/// The session's relay to PipeWire for the qube: only its sound backend may connect.
pub fn sound_relay_label(id: u8) -> String {
    format!("system_u:object_r:cells_pipewire_t:s0:c{id}")
}
/// The sound backend's vhost-user socket: only the qube's VMM may connect.
pub fn sound_device_label(id: u8) -> String {
    format!("system_u:object_r:cells_sound_device_t:s0:c{id}")
}
/// niri's restricted socket for the qube: a type of its own, so that the qube's VMM, which may use its window
/// socket, cannot reach niri past the proxy.
pub fn compositor_label(id: u8) -> String {
    format!("system_u:object_r:cells_compositor_t:s0:c{id}")
}

/// A standalone qube: QEMU, because crosvm boots neither ISOs nor UEFI installers. Its screen is QEMU's SDL
/// window with GL, rendered in software by Mesa's llvmpipe (forced by the service environment), which connects
/// to the qube's filtered window socket like any qube's programs.
/// SDL, not GTK: GTK's image loaders start helper processes, which QEMU's sandbox forbids, and it crashed.
/// The first element is the program.
pub fn standalone_arguments(paths: &Paths, name: &str, qube: &Qube) -> Vec<String> {
    let show = |p: &Path| p.display().to_string();
    let cpu = if qube.nested { "host" } else { "host,-vmx,-svm" };
    let mut args: Vec<String> = vec!["/usr/bin/qemu-kvm".into()];
    let mut add = |flag: &str, value: String| args.extend([flag.to_owned(), value]);
    add("-name", format!("{name},process=cells-{name}"));
    // A virtual IOMMU needs the split irqchip for interrupt remapping, and must come before every PCI device.
    add("-machine", if qube.iommu { "q35,accel=kvm,smm=on,kernel-irqchip=split" } else { "q35,accel=kvm,smm=on" }.into());
    if qube.iommu {
        add("-device", "intel-iommu,intremap=on,caching-mode=on".into());
    }
    add("-cpu", cpu.into());
    add("-smp", qube.vcpus.to_string());
    add("-m", qube.memory.to_string());
    add("-sandbox", "on,obsolete=deny,elevateprivileges=deny,spawn=deny,resourcecontrol=deny".into());
    add("-global", "driver=cfi.pflash01,property=secure,value=on".into());
    add("-drive", format!("if=pflash,format=qcow2,readonly=on,file={OVMF_CODE}"));
    add("-drive", format!("if=pflash,format=qcow2,file={}", show(&paths.vars(name))));
    add("-drive", format!("file={},format=raw,if=virtio,discard=unmap", show(&paths.private(name, false))));
    if let Some(iso) = &qube.iso {
        add("-drive", format!("file={},media=cdrom,readonly=on,if=ide", show(&paths.isos.join(iso))));
    }
    add("-device", "virtio-vga".into());
    add("-display", "sdl,gl=on".into());
    add("-device", "qemu-xhci".into());
    add("-device", "usb-tablet".into());
    add("-device", "virtio-rng-pci".into());
    add("-audio", "none".into());
    // With an IOMMU, Intel cards: a hypervisor inside passes them on more surely than virtio devices.
    let card = if qube.iommu { "e1000e" } else { "virtio-net-pci" };
    if qube.network {
        add("-netdev", format!("tap,id=net,ifname={},script=no,downscript=no", tap(qube.id)));
        add("-device", format!("{card},netdev=net,mac={}", mac(qube.id)));
    }
    if qube.bridge {
        add("-netdev", format!("tap,id=lab,ifname={},script=no,downscript=no", lab_tap(qube.id)));
        add("-device", format!("{card},netdev=lab,mac={}", lab_mac(qube.id)));
    }
    add("-qmp", format!("unix:{},server=on,wait=off", show(&paths.qmp(qube.id))));
    args.push("-nodefaults".into());
    args.push("-no-user-config".into());
    args
}

/// `nested` is always passed: crosvm's own default would show VMX and SVM to every guest.
/// The first element is the program.
pub fn arguments(paths: &Paths, name: &str, qube: &Qube, disposable: bool) -> Vec<String> {
    let show = |p: &Path| p.display().to_string();
    let mut kernel = format!("console=ttyS0 root=/dev/vda1 rw panic=-1 net.ifnames=0 systemd.ssh_auto=no systemd.hostname={name}");
    let mut args: Vec<String> = ["/usr/bin/crosvm", "run", "--pivot-root", "/run/cells-empty", "--nested"].map(String::from).into();
    args.push(format!("mode={}", if qube.nested { "on" } else { "off" }));
    let mut add = |flag: &str, value: String| args.extend([flag.to_owned(), value]);
    add("--cpus", qube.vcpus.to_string());
    add("--mem", qube.memory.to_string());
    add("--gpu", "backend=virglrenderer,context-types=cross-domain".into());
    add("--wayland-sock", show(&paths.window(name)));
    add("--vsock", format!("cid={}", cid(qube.id)));
    add("--block", format!("path={}", show(&paths.root(name))));
    add("--block", format!("path={}", show(&paths.private(name, disposable))));
    if qube.audio {
        // vhost-device-sound accepts queues of at most 64 entries and refuses crosvm's larger default.
        add("--vhost-user", format!("type=sound,socket={},max-queue-size=64", show(&paths.sound_device(qube.id))));
    }
    if qube.network {
        add("--net", format!("tap-name={},mac={}", tap(qube.id), mac(qube.id)));
        kernel += &format!(" ip={}::10.137.1.1:255.255.255.0:{name}:eth0:off", address(qube.id));
    }
    if qube.bridge {
        add("--net", format!("tap-name={},mac={}", lab_tap(qube.id), lab_mac(qube.id)));
        // Cards are numbered in the order given here. The template asks for a lease on the one named here.
        kernel += if qube.network { " cells.bridge=eth1" } else { " cells.bridge=eth0" };
    }
    add("--serial", "type=stdout,hardware=serial,num=1,console=true".into());
    add("-p", kernel);
    args.push("--no-usb".into());
    // The nested kernel has KVM; ordinary qubes do not even carry the code.
    args.push(show(&paths.kernels.join(if qube.nested { "nested" } else { "app" })));
    args
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::qube::parse;

    #[test]
    fn labels_carry_the_qubes_own_category() {
        assert_eq!(image_label(10), "system_u:object_r:cells_image_t:s0:c10");
        assert_eq!(window_label(200), "system_u:object_r:cells_window_t:s0:c200");
        assert_ne!(image_label(10), image_label(11));
        assert_eq!(compositor_label(12), "system_u:object_r:cells_compositor_t:s0:c12");
        let paths = Paths::default();
        assert_eq!(paths.compositor("work"), Path::new("/run/cells/windows/work.up"));
        assert_eq!(paths.clipboard("work"), Path::new("/run/cells/windows/work.clipboard"));
    }

    #[test]
    fn a_plain_qube_has_no_network_and_no_vmx() {
        let q = parse("vault", "id = 11\ntemplate = \"t\"\nlabel = \"black\"\n").unwrap();
        let args = arguments(&Paths::default(), "vault", &q, false).join(" ");
        assert!(args.contains("--nested mode=off") && args.ends_with("/kernels/app") && args.starts_with("/usr/bin/crosvm run "));
        assert!(!args.contains("--net ") && !args.contains(" ip="));
        assert!(args.contains("/private/vault.img"));
    }

    #[test]
    fn standalone_qubes_hide_vmx_unless_nested() {
        let q = parse("full", "id = 20\nlabel = \"red\"\nstandalone = true\niso = \"a.iso\"\n").unwrap();
        let args = standalone_arguments(&Paths::default(), "full", &q).join(" ");
        assert!(args.starts_with("/usr/bin/qemu-kvm ") && args.contains("-cpu host,-vmx,-svm"));
        assert!(args.contains("/var/lib/cells/isos/a.iso,media=cdrom") && args.contains("-sandbox on"));
        assert!(args.contains("-display sdl,gl=on"), "standalone display uses Mesa llvmpipe, not gl=off");
        assert!(!args.contains("-netdev"));
    }

    #[test]
    fn audio_adds_the_sound_backend_and_nothing_without_it() {
        let with = parse("work", "id = 10\ntemplate = \"fedora-minimal\"\nlabel = \"blue\"\naudio = true\n").unwrap();
        let args = arguments(&Paths::default(), "work", &with, false).join(" ");
        assert!(args.contains("--vhost-user type=sound,socket=/run/cells/sound/q10.vhost,max-queue-size=64"));
        let without = parse("work", "id = 10\ntemplate = \"fedora-minimal\"\nlabel = \"blue\"\n").unwrap();
        assert!(!arguments(&Paths::default(), "work", &without, false).join(" ").contains("vhost-user"));
    }

    #[test]
    fn a_virtual_iommu_comes_first_with_intel_cards() {
        let q = parse("full", "id = 20\nlabel = \"red\"\nstandalone = true\nnetwork = true\niommu = true\n").unwrap();
        let args = standalone_arguments(&Paths::default(), "full", &q);
        let iommu = args.iter().position(|a| a.starts_with("intel-iommu,intremap=on")).expect("an IOMMU");
        let first_pci = args.iter().position(|a| a.contains("if=virtio") || a.starts_with("virtio-") || a.starts_with("e1000e")).unwrap();
        assert!(iommu < first_pci, "the IOMMU comes before every PCI device");
        let all = args.join(" ");
        assert!(all.contains("kernel-irqchip=split") && all.contains("e1000e,netdev=net,mac=02:ce:11:01:00:14") && !all.contains("virtio-net-pci"));
        let plain = standalone_arguments(&Paths::default(), "full", &parse("full", "id = 20\nlabel = \"red\"\nstandalone = true\nnetwork = true\n").unwrap()).join(" ");
        assert!(!plain.contains("intel-iommu") && !plain.contains("kernel-irqchip") && plain.contains("virtio-net-pci"));
    }

    #[test]
    fn the_lab_card_comes_after_the_network_card() {
        let text = "id = 12\ntemplate = \"t\"\nlabel = \"red\"\nbridge = true\n";
        let alone = arguments(&Paths::default(), "lab", &parse("lab", text).unwrap(), false).join(" ");
        assert!(alone.contains("tap-name=ct-b12,mac=02:ce:11:02:00:0c") && alone.contains("cells.bridge=eth0"));
        assert!(!alone.contains("ct-q12") && !alone.contains(" ip="));
        let both = arguments(&Paths::default(), "lab", &parse("lab", &format!("{text}network = true\n")).unwrap(), false).join(" ");
        assert!(both.find("ct-q12").unwrap() < both.find("ct-b12").unwrap() && both.contains("cells.bridge=eth1"));
        let full = parse("full", "id = 20\nlabel = \"red\"\nstandalone = true\nbridge = true\n").unwrap();
        let full = standalone_arguments(&Paths::default(), "full", &full).join(" ");
        assert!(full.contains("ifname=ct-b20,") && full.contains("netdev=lab,mac=02:ce:11:02:00:14") && !full.contains("ct-q20"));
    }

    #[test]
    fn options_are_passed_on() {
        let q = parse("lab", "id = 12\ntemplate = \"t\"\nlabel = \"red\"\nnetwork = true\nnested = true\n").unwrap();
        let args = arguments(&Paths::default(), "lab", &q, true).join(" ");
        assert!(args.contains("--nested mode=on") && args.ends_with("/kernels/nested"));
        assert!(args.contains("tap-name=ct-q12,mac=02:ce:11:01:00:0c") && args.contains("ip=10.137.1.12::"));
        assert!(args.contains("/run/lab-private.img") && !args.contains("/private/lab.img"));
    }
}
