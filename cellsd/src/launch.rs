//! How a qube definition becomes a crosvm command line, and which files belong to it.
use std::path::{Path, PathBuf};

use crate::qube::{address, cid, mac, tap, Qube};

pub struct Paths {
    pub templates: PathBuf,
    pub run: PathBuf,
    pub private: PathBuf,
    pub kernels: PathBuf,
    pub windows: PathBuf,
}

impl Default for Paths {
    fn default() -> Self {
        Paths {
            templates: "/var/lib/cells/templates".into(),
            run: "/var/lib/cells/run".into(),
            private: "/var/lib/cells/private".into(),
            kernels: "/usr/lib/cells/kernels".into(),
            windows: "/run/cells/windows".into(),
        }
    }
}

impl Paths {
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
    pub fn window(&self, name: &str) -> PathBuf {
        self.windows.join(name)
    }
}

/// `nested` is always passed: crosvm's own default would show VMX and SVM to every guest.
pub fn arguments(paths: &Paths, name: &str, qube: &Qube, disposable: bool) -> Vec<String> {
    let show = |p: &Path| p.display().to_string();
    let mut kernel = format!("console=ttyS0 root=/dev/vda1 rw panic=-1 net.ifnames=0 systemd.hostname={name}");
    let mut args: Vec<String> = ["run", "--pivot-root", "/run/cells-empty", "--nested"].map(String::from).into();
    args.push(format!("mode={}", if qube.nested { "on" } else { "off" }));
    let mut add = |flag: &str, value: String| args.extend([flag.to_owned(), value]);
    add("--cpus", qube.vcpus.to_string());
    add("--mem", qube.memory.to_string());
    add("--gpu", "backend=virglrenderer,context-types=cross-domain".into());
    add("--wayland-sock", show(&paths.window(name)));
    add("--vsock", format!("cid={}", cid(qube.id)));
    add("--block", format!("path={}", show(&paths.root(name))));
    add("--block", format!("path={}", show(&paths.private(name, disposable))));
    if qube.network {
        add("--net", format!("tap-name={},mac={}", tap(qube.id), mac(qube.id)));
        kernel += &format!(" ip={}::10.137.1.1:255.255.255.0:{name}:eth0:off", address(qube.id));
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
    fn a_plain_qube_has_no_network_and_no_vmx() {
        let q = parse("vault", "id = 11\ntemplate = \"t\"\nlabel = \"black\"\n").unwrap();
        let args = arguments(&Paths::default(), "vault", &q, false).join(" ");
        assert!(args.contains("--nested mode=off") && args.ends_with("/kernels/app"));
        assert!(!args.contains("--net ") && !args.contains(" ip="));
        assert!(args.contains("/private/vault.img"));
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
