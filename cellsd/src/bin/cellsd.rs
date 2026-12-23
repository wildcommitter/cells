//! Host daemon: starts and stops qubes and brokers calls between them.
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::{
        fs::{FileTypeExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    process::{exit, Command, Stdio},
    sync::{Arc, Condvar, Mutex, MutexGuard, Weak},
    thread,
    time::{Duration, Instant},
};

use cells::{
    broker,
    control::{self, SOCKET},
    input::{self, Kind},
    launch::{self, Paths},
    files,
    policy::{Action, Policy, NEW_DISPOSABLE},
    qube::{self, Qube, Result, DISPOSABLE_IDS},
    request::{self, AGENT_PORT, HOST_PORT},
    stream,
    usb,
};
use vsock::{VsockListener, VMADDR_CID_ANY};

const QUBES: &str = "/etc/cells/qubes.d";
const POLICY: &str = "/etc/cells/policy.d";
const RUNTIME: &str = "/run/cells";
const INPUT_SOCKET: &str = "/run/cells/input.sock";
const INPUT_ASK_SOCKET: &str = "/run/cells/input-ask.sock";
const INPUT_CONF: &str = "/etc/cells/input.conf";
const START_LIMIT: Duration = Duration::from_secs(30);
const STOP_LIMIT: Duration = Duration::from_secs(20);

struct Running {
    qube: Qube,
    disposable: bool,
}

#[derive(Default)]
struct State {
    running: HashMap<String, Running>,
    /// USB devices of sys-usb lent to a qube, by bus id.
    usb: HashMap<String, Lent>,
}

/// A device lent over USB/IP: the qube it went to, and both ends of the connection the host splices.
struct Lent {
    qube: String,
    ends: (UnixStream, UnixStream),
}

struct Daemon {
    /// For the threads that outlive a call.
    me: Weak<Daemon>,
    paths: Paths,
    state: Mutex<State>,
    /// Signalled whenever a qube has ended and been cleaned up.
    ended: Condvar,
    /// The helper in the user's graphical session. One request at a time.
    session: Mutex<Option<Session>>,
    firewall_dirty: Mutex<bool>,
    firewall_wake: Condvar,
}

const SYS_FIREWALL_CID: u32 = 1001;
const FIREWALL_PORT: u32 = 5000;

/// A definition value from the command line, checked by type.
fn toml_value(key: &str, value: &str) -> Result<String> {
    match key {
        "network" | "bridge" | "nested" | "autostart" | "disposable_template" | "standalone" | "iommu" | "audio" | "microphone" => match value {
            "on" | "true" | "yes" => Ok("true".into()),
            "off" | "false" | "no" => Ok("false".into()),
            _ => Err(format!("{key} is on or off")),
        },
        "memory" | "vcpus" | "disk_gb" | "private_gb" => value.parse::<u32>().map(|n| n.to_string()).map_err(|_| format!("{key} is a number")),
        // An empty iso detaches it; the file name is checked when the definition is parsed.
        "iso" if value.is_empty() => Ok(String::new()),
        "iso" if value.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) => Ok(format!("\"{value}\"")),
        "default_dispvm" if value.is_empty() => Ok(String::new()),
        "label" | "template" | "default_dispvm" if value.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') => Ok(format!("\"{value}\"")),
        _ => Err(format!("cannot set {key} to {value:?}")),
    }
}

struct Session {
    write: UnixStream,
    read: BufReader<UnixStream>,
}

fn run(program: &str, args: &[&str]) -> Result<()> {
    let output = Command::new(program).args(args).stdin(Stdio::null()).output().map_err(|e| format!("{program}: {e}"))?;
    if output.status.success() {
        return Ok(());
    }
    Err(format!("{program} {}: {}", args.first().unwrap_or(&""), String::from_utf8_lossy(&output.stderr).trim()))
}

/// Plugs the qube's network ports into the host switch.
fn plug(qube: &Qube) -> Result<()> {
    if qube.network {
        let (tap, mac, ip) = (qube::tap(qube.id), qube::mac(qube.id), qube::address(qube.id).to_string());
        run("/usr/libexec/cells/net", &["attach", "cells-down", &tap, &mac, &ip, "leaf", &user(qube.id)])?;
    }
    if qube.bridge {
        // sys-bridge runs only once a qube needs it. Starting it again does nothing.
        run("systemctl", &["start", "cells-sys@sys-bridge.service"])?;
        run("/usr/libexec/cells/net", &["attach-lab", &qube::lab_tap(qube.id), &user(qube.id)])?;
    }
    Ok(())
}

fn text(path: &Path) -> String {
    path.display().to_string()
}

impl Daemon {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn start(&self, name: &str) -> Result<()> {
        let qube = qube::load(Path::new(QUBES))?.remove(name).ok_or(format!("no qube named {name}"))?;
        self.launch(name, qube, false)
    }

    /// A new disposable from `template`, a qube with `disposable_template = true`.
    fn start_disposable(&self, template: &str) -> Result<String> {
        let mut qube = qube::load(Path::new(QUBES))?.remove(template).ok_or(format!("no qube named {template}"))?;
        if !qube.disposable_template {
            return Err(format!("{template} is not a disposable template"));
        }
        let used: Vec<u8> = self.state().running.values().map(|r| r.qube.id).collect();
        qube.id = DISPOSABLE_IDS.into_iter().find(|id| !used.contains(id)).ok_or("too many disposables")?;
        let name = format!("disp{}", qube.id);
        self.launch(&name, qube, true)?;
        Ok(name)
    }

    fn launch(&self, name: &str, qube: Qube, disposable: bool) -> Result<()> {
        {
            // Claim the name first, so two starts cannot race for one disk.
            let mut state = self.state();
            if state.running.contains_key(name) {
                return Err(format!("{name} is already running"));
            }
            state.running.insert(name.into(), Running { qube: qube.clone(), disposable });
        }
        let result = self.prepare(name, &qube, disposable).and_then(|()| {
            // Waits until the unit ends, for whatever reason, and then cleans up.
            let (daemon, name, unit) = (self.me.upgrade().ok_or("shutting down")?, name.to_owned(), unit(qube.id, qube.standalone));
            let mut child = Command::new("systemctl").args(["start", "--wait", &unit]).spawn().map_err(|e| e.to_string())?;
            thread::spawn(move || {
                let _ = child.wait();
                daemon.clean(&name);
            });
            Ok(())
        });
        if result.is_err() {
            self.clean(name);
        }
        result
    }

    fn prepare(&self, name: &str, qube: &Qube, disposable: bool) -> Result<()> {
        if qube.standalone {
            return self.prepare_standalone(name, qube);
        }
        let template = self.paths.template(qube);
        if !template.is_file() {
            return Err(format!("template {} is missing", qube.template));
        }
        let root = text(&self.paths.root(name));
        run("cp", &["--reflink=auto", "--sparse=always", "--", &text(&template), &root])?;
        let private = self.paths.private(name, disposable);
        if !private.exists() {
            // Under another name until it is complete: a crash must not leave a half-made home behind.
            let new = private.with_extension("new");
            File::create(&new).and_then(|f| f.set_len(u64::from(qube.private_gb) << 30)).map_err(|e| format!("private volume: {e}"))?;
            run("mkfs.ext4", &["-q", "-F", "-L", "private", "-E", "lazy_itable_init=1,root_owner=0:0", &text(&new)])?;
            fs::rename(&new, &private).map_err(|e| e.to_string())?;
        }
        // A larger private_gb grows the volume and its file system, offline. It never shrinks.
        let want = u64::from(qube.private_gb) << 30;
        if fs::metadata(&private).map_err(|e| e.to_string())?.len() < want {
            fs::OpenOptions::new().write(true).open(&private).and_then(|f| f.set_len(want)).map_err(|e| format!("private volume: {e}"))?;
            // e2fsck exits 1 when it fixed something, which is fine before a resize.
            let _ = Command::new("e2fsck").args(["-f", "-p", "--", &text(&private)]).status();
            run("resize2fs", &["-f", "--", &text(&private)])?;
        }
        // Each qube's VMM runs as a user of its own, so it can open only its own disks and window socket.
        let owner = format!("{0}:{0}", user(qube.id));
        run("chown", &[&owner, "--", &root, &text(&private)])?;
        run("chmod", &["0600", "--", &root, &text(&private)])?;
        // And in an SELinux category of its own: a second wall, should the first one fail.
        run("chcon", &[&launch::image_label(qube.id), "--", &root, &text(&private)])?;
        plug(qube)?;
        self.window(name, qube.id)?;
        if qube.audio {
            self.sound(name, qube)?;
        }
        // The proxy made the socket; only this qube's user may connect to it.
        let socket = text(&self.paths.window(name));
        run("chgrp", &[&user(qube.id), "--", &socket])?;
        run("chmod", &["0660", "--", &socket])?;
        run("chcon", &[&launch::window_label(qube.id), "--", &socket])?;
        let args = launch::arguments(&self.paths, name, qube, disposable).join("\n");
        let file = args_file(qube.id);
        fs::write(&file, args + "\n").map_err(|e| e.to_string())?;
        run("chown", &[&user(qube.id), "--", &text(&file)])
    }

    fn prepare_standalone(&self, name: &str, qube: &Qube) -> Result<()> {
        let owner = format!("{0}:{0}", user(qube.id));
        let disk = self.paths.private(name, false);
        if !disk.exists() {
            File::create(&disk).and_then(|f| f.set_len(u64::from(qube.disk_gb) << 30)).map_err(|e| format!("disk: {e}"))?;
        }
        let vars = self.paths.vars(name);
        if !vars.exists() {
            run("cp", &["--", launch::OVMF_VARS, &text(&vars)])?;
        }
        if let Some(iso) = &qube.iso {
            if !self.paths.isos.join(iso).is_file() {
                return Err(format!("{iso} is not in {}", self.paths.isos.display()));
            }
        }
        run("chown", &[&owner, "--", &text(&disk), &text(&vars)])?;
        run("chmod", &["0600", "--", &text(&disk), &text(&vars)])?;
        // QEMU's control socket goes in a directory of the qube's own.
        let qmp = self.paths.qmp(qube.id);
        let dir = qmp.parent().ok_or("bad control socket path")?;
        let _ = fs::remove_dir_all(dir);
        fs::create_dir(dir).map_err(|e| e.to_string())?;
        run("chown", &[&owner, "--", &text(dir)])?;
        run("chmod", &["0700", "--", &text(dir)])?;
        plug(qube)?;
        self.window(name, qube.id)?;
        let socket = text(&self.paths.window(name));
        run("chgrp", &[&user(qube.id), "--", &socket])?;
        run("chmod", &["0660", "--", &socket])?;
        // The same walls as a crosvm qube's: its disks, window socket and control directory carry its category.
        run("chcon", &[&launch::image_label(qube.id), "--", &text(&disk), &text(&vars)])?;
        run("chcon", &[&launch::window_label(qube.id), "--", &socket])?;
        run("chcon", &["-l", &qube::level(qube.id), "--", &text(dir)])?;
        // QEMU's GTK window connects to the qube's own filtered window socket.
        let env = Path::new(RUNTIME).join(format!("q{}.env", qube.id));
        fs::write(&env, format!("WAYLAND_DISPLAY={socket}\n")).map_err(|e| e.to_string())?;
        let args = launch::standalone_arguments(&self.paths, name, qube).join("\n");
        let file = args_file(qube.id);
        fs::write(&file, args + "\n").map_err(|e| e.to_string())?;
        run("chown", &[&user(qube.id), "--", &text(&file)])
    }

    /// The qube's window path: the session registers a restricted socket with niri (cells-wlctx), then its proxy
    /// starts as a service of its own (cells-wlproxy@ID: a user of its own, the qube's category) and makes the
    /// qube's window socket. The proxy alone may connect to niri's socket.
    fn window(&self, name: &str, id: u8) -> Result<()> {
        self.ask_session(&["window", name])?;
        let compositor = text(&self.paths.compositor(name));
        run("chmod", &["0660", "--", &compositor])?;
        run("chcon", &[&launch::compositor_label(id), "--", &compositor])?;
        fs::write(Path::new(RUNTIME).join(format!("w{id}.env")), format!("QUBE={name}\n")).map_err(|e| e.to_string())?;
        run("systemctl", &["start", &format!("cells-wlproxy@{id}.service")])?;
        let socket = self.paths.window(name);
        let deadline = Instant::now() + Duration::from_secs(15);
        while !socket.exists() {
            if Instant::now() > deadline {
                return Err(format!("{name}: the window proxy did not start"));
            }
            thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }

    /// The qube's sound: the session starts a relay to PipeWire (cells::sound), then its backend starts as a service of
    /// its own (cells-sound@ID: a user of its own, the qube's category) and makes the vhost-user socket crosvm uses.
    /// The microphone is offered only with `microphone = true`.
    fn sound(&self, name: &str, qube: &Qube) -> Result<()> {
        self.ask_session(&["sound", name])?;
        let relay = text(&self.paths.sound_relay(name));
        run("chmod", &["0660", "--", &relay])?;
        run("chcon", &[&launch::sound_relay_label(qube.id), "--", &relay])?;
        let capture = if qube.microphone { "--capture" } else { "" };
        let env = format!("PIPEWIRE_REMOTE={relay}\nCAPTURE={capture}\n");
        fs::write(Path::new(RUNTIME).join(format!("s{}.env", qube.id)), env).map_err(|e| e.to_string())?;
        run("systemctl", &["start", &format!("cells-sound@{}.service", qube.id)])?;
        let device = self.paths.sound_device(qube.id);
        let deadline = Instant::now() + Duration::from_secs(15);
        while !device.exists() {
            if Instant::now() > deadline {
                return Err(format!("{name}: the sound backend did not start"));
            }
            thread::sleep(Duration::from_millis(100));
        }
        let device = text(&device);
        run("chgrp", &[&user(qube.id), "--", &device])?;
        run("chmod", &["0660", "--", &device])?;
        run("chcon", &[&launch::sound_device_label(qube.id), "--", &device])
    }

    /// Undo `prepare`, however far it got.
    fn clean(&self, name: &str) {
        let (id, disposable) = match self.state().running.get(name) {
            Some(r) => (r.qube.id, r.disposable),
            None => return,
        };
        let _ = Command::new("systemctl").args(["stop", &format!("cells-wlproxy@{id}.service"), &format!("cells-sound@{id}.service")]).status();
        let _ = self.ask_session(&["close", name]);
        let _ = fs::remove_file(Path::new(RUNTIME).join(format!("w{id}.env")));
        let _ = (fs::remove_file(Path::new(RUNTIME).join(format!("s{id}.env"))), fs::remove_file(self.paths.sound_device(id)));
        let _ = (fs::remove_file(self.paths.window(name)), fs::remove_file(self.paths.clipboard(name)));
        // By what is there, not by the definition: it may have failed halfway.
        for tap in [qube::tap(id), qube::lab_tap(id)] {
            if Path::new("/sys/class/net").join(&tap).exists() {
                if let Err(e) = run("/usr/libexec/cells/net", &["detach", &tap]) {
                    eprintln!("{name}: {e}");
                }
            }
        }
        let _ = (fs::remove_file(self.paths.root(name)), fs::remove_file(args_file(id)));
        let _ = fs::remove_file(Path::new(RUNTIME).join(format!("q{id}.env")));
        let _ = fs::remove_dir_all(self.paths.qmp(id).parent().unwrap_or(Path::new("/nonexistent")));
        if disposable {
            let _ = fs::remove_file(self.paths.private(name, true));
        }
        self.state().running.remove(name);
        self.ended.notify_all();
        eprintln!("{name}: stopped");
    }

    /// Asks the qube to shut down, so that its file system is clean, and insists after a while.
    fn stop(&self, name: &str) -> Result<()> {
        let (id, standalone) = self.state().running.get(name).map(|r| (r.qube.id, r.qube.standalone)).ok_or(format!("{name} is not running"))?;
        if standalone {
            // The ACPI power button, through QEMU's control socket: the guest shuts down by itself.
            if let Ok(mut qmp) = UnixStream::connect(self.paths.qmp(id)) {
                let _ = qmp.write_all(b"{\"execute\":\"qmp_capabilities\"}\n{\"execute\":\"system_powerdown\"}\n");
            }
        } else {
            let _ = stream::connect(qube::cid(id), AGENT_PORT + 1);
        }
        let wait = |limit| {
            let gone = |s: &mut State| s.running.contains_key(name);
            let (state, _) = self.ended.wait_timeout_while(self.state(), limit, gone).unwrap_or_else(|e| e.into_inner());
            !state.running.contains_key(name)
        };
        if wait(STOP_LIMIT) {
            return Ok(());
        }
        eprintln!("{name}: did not shut down, stopping it");
        run("systemctl", &["stop", &unit(id, standalone)])?;
        if wait(STOP_LIMIT) { Ok(()) } else { Err(format!("{name} does not stop")) }
    }

    /// Connects to a qube's agent, waiting for it to boot.
    fn agent(&self, name: &str) -> Result<UnixStream> {
        if self.definitions()?.get(name).is_some_and(|q| q.standalone) {
            return Err(format!("{name} is a standalone qube: it has no agent, so nothing can be run in it from here"));
        }
        let deadline = Instant::now() + START_LIMIT;
        loop {
            let id = self.state().running.get(name).map(|r| r.qube.id).ok_or(format!("{name} stopped"))?;
            match stream::connect(qube::cid(id), AGENT_PORT) {
                Ok(agent) => return Ok(agent),
                Err(e) if Instant::now() > deadline => return Err(format!("{name} does not answer: {e}")),
                Err(_) => thread::sleep(Duration::from_millis(100)),
            }
        }
    }

    fn ask_session(&self, words: &[&str]) -> Result<Vec<String>> {
        let mut guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
        let session = guard.as_mut().ok_or("nobody is logged in to the desktop")?;
        let answer = control::send(&mut session.write, words).and_then(|()| control::receive(&mut session.read));
        match answer {
            Ok(Some(answer)) if answer.first().is_some_and(|w| w == "ok") => Ok(answer),
            Ok(Some(answer)) => Err(answer.join(" ")),
            _ => {
                *guard = None;
                Err("the desktop session is gone".into())
            }
        }
    }

    fn list(&self) -> Result<String> {
        let state = self.state();
        let mut lines = Vec::new();
        for (name, q) in qube::load(Path::new(QUBES))? {
            let status = if state.running.contains_key(&name) { "running" } else { "stopped" };
            lines.push(format!("{name}\t{status}\t{}\t{}", format!("{:?}", q.label).to_lowercase(), q.template));
        }
        for (name, r) in state.running.iter().filter(|(_, r)| r.disposable) {
            lines.push(format!("{name}\trunning\t{}\t{}", format!("{:?}", r.qube.label).to_lowercase(), r.qube.template));
        }
        lines.sort();
        Ok(lines.join("\n"))
    }

    /// A service of sys-usb's agent, through Cloud Hypervisor's hybrid vsock: CONNECT PORT, then OK.
    fn sys_usb(&self, service: &str) -> Result<UnixStream> {
        let mut socket = UnixStream::connect(usb::SYS_USB_VSOCK).map_err(|e| format!("sys-usb is not running: {e}"))?;
        socket.set_read_timeout(Some(Duration::from_secs(10))).map_err(|e| e.to_string())?;
        socket.write_all(format!("CONNECT {AGENT_PORT}\n").as_bytes()).map_err(|e| e.to_string())?;
        let answer = request::read_line(&mut socket).map_err(|e| format!("sys-usb: {e}"))?;
        if !answer.starts_with("OK ") {
            return Err("sys-usb's agent is not up yet".into());
        }
        socket.set_read_timeout(None).map_err(|e| e.to_string())?;
        broker::serve(socket, service, "host")
    }

    /// The USB input proxy (cells::input): while sys-usb runs, its input stream goes, unread, to cells-input.
    fn input_loop(&self) {
        let mut said = String::new();
        loop {
            let result = self.sys_usb("cells.InputEvents").and_then(|mut from| {
                let mut to = UnixStream::connect(INPUT_SOCKET).map_err(|e| format!("cells-input: {e}"))?;
                eprintln!("input: forwarding sys-usb's keyboards and mice");
                said.clear();
                io::copy(&mut from, &mut to).map(|_| ()).map_err(|e| e.to_string())
            });
            if let Err(e) = result {
                if e != said {
                    eprintln!("input: {e}; trying again");
                    said = e;
                }
            }
            thread::sleep(Duration::from_secs(3));
        }
    }

    /// cells-input asks before it uses a new device: input.conf, or the owner's answer. Only its user can connect
    /// (the socket's group); it says only a kind, and hears yes or no.
    fn input_ask_loop(&self) {
        let _ = fs::remove_file(INPUT_ASK_SOCKET);
        let listener = match UnixListener::bind(INPUT_ASK_SOCKET) {
            Ok(l) => l,
            Err(e) => return eprintln!("input: {INPUT_ASK_SOCKET}: {e}"),
        };
        if let Err(e) = run("chgrp", &["cells-input", "--", INPUT_ASK_SOCKET]).and_then(|()| run("chmod", &["0660", "--", INPUT_ASK_SOCKET])) {
            return eprintln!("input: {e}");
        }
        for connection in listener.incoming().flatten() {
            let mut connection = connection;
            let _ = connection.set_read_timeout(Some(Duration::from_secs(5)));
            let mut line = String::new();
            let _ = BufReader::new((&connection).take(16)).read_line(&mut line);
            let kind = [Kind::Keyboard, Kind::Mouse, Kind::Tablet].into_iter().find(|k| k.word() == line.trim());
            let yes = kind.is_some_and(|kind| {
                let conf = fs::read_to_string(INPUT_CONF).unwrap_or_default();
                let yes = match input::decision(&conf, kind) {
                    "allow" => true,
                    "ask" => self.ask_session(&["ask", kind.service(), "sys-usb", "host"]).is_ok_and(|a| a.get(1).is_some_and(|w| w == "yes")),
                    _ => false,
                };
                eprintln!("input: a {} from sys-usb: {}", kind.word(), if yes { "allowed" } else { "refused" });
                yes
            });
            let _ = connection.write_all(if yes { b"yes\n" } else { b"no\n" });
        }
    }

    /// sys-usb's devices, checked and cleaned (cells::usb), with the qube each is lent to.
    fn usb_list(&self) -> Result<String> {
        let mut text = String::new();
        let mut from = self.sys_usb("cells.USBList")?;
        from.set_read_timeout(Some(Duration::from_secs(10))).map_err(|e| e.to_string())?;
        (&mut from).take(64 * 1024).read_to_string(&mut text).map_err(|e| format!("sys-usb: {e}"))?;
        let state = self.state();
        let lines: Vec<String> = usb::parse_list(&text)
            .into_iter()
            .map(|d| {
                let to = state.usb.get(&d.busid).map_or("-", |l| l.qube.as_str());
                format!("{}\t{}\t{}\t{to}", d.busid, d.id, d.description)
            })
            .collect();
        Ok(lines.join("\n"))
    }

    /// Lends a device: sys-usb binds it to usbip-host and gives the kernel its end; the qube attaches its end
    /// to its virtual host controller; the host only copies bytes between the two, and never parses them.
    fn usb_attach(&self, busid: &str, qube: &str) -> Result<()> {
        if !usb::valid_busid(busid) {
            return Err(format!("bad bus id {busid}"));
        }
        if let Some(lent) = self.state().usb.get(busid) {
            return Err(format!("{busid} is lent to {} already", lent.qube));
        }
        if self.definitions()?.get(qube).is_some_and(|q| q.standalone) {
            return Err(format!("{qube} is a standalone qube: it has no agent to take a device"));
        }
        if !self.state().running.contains_key(qube) {
            self.start(qube)?;
        }
        let mut export = self.sys_usb("cells.USBExport")?;
        export.write_all(format!("{busid}\n").as_bytes()).map_err(|e| e.to_string())?;
        let (devid, speed) = usb::parse_export(&request::read_line(&mut export).map_err(|e| format!("sys-usb: {e}"))?)?;
        let undo = |e: String| {
            let _ = export.shutdown(std::net::Shutdown::Both);
            e
        };
        let mut import = self.agent(qube).and_then(|a| broker::serve(a, "cells.USBImport", "host")).map_err(undo)?;
        import.write_all(format!("{devid} {speed}\n").as_bytes()).map_err(|e| undo(e.to_string()))?;
        let answer = request::read_line(&mut import).map_err(|e| undo(e.to_string()))?;
        if !answer.starts_with("ok ") {
            let _ = import.shutdown(std::net::Shutdown::Both);
            return Err(undo(format!("{qube} refused the device: {}", usb::clean(&answer))));
        }
        let ends = (export.try_clone().map_err(|e| e.to_string())?, import.try_clone().map_err(|e| e.to_string())?);
        self.state().usb.insert(busid.into(), Lent { qube: qube.into(), ends });
        eprintln!("usb: {busid} lent to {qube}");
        let (daemon, busid) = (self.me.upgrade().ok_or("shutting down")?, busid.to_owned());
        thread::spawn(move || {
            let _ = stream::splice(export, import);
            daemon.state().usb.remove(&busid);
            eprintln!("usb: {busid} is back in sys-usb");
        });
        Ok(())
    }

    /// Ends the connection: the qube's kernel drops the device, and sys-usb takes it back.
    fn usb_detach(&self, busid: &str) -> Result<()> {
        let state = self.state();
        let lent = state.usb.get(busid).ok_or(format!("{busid} is not lent to any qube"))?;
        let _ = (lent.ends.0.shutdown(std::net::Shutdown::Both), lent.ends.1.shutdown(std::net::Shutdown::Both));
        Ok(())
    }

    /// For the launcher: every qube with its template and kind (qube, dvm for a disposable template, standalone).
    fn menu(&self) -> Result<String> {
        let lines: Vec<String> = qube::load(Path::new(QUBES))?
            .into_iter()
            .map(|(name, q)| {
                let kind = if q.standalone { "standalone" } else if q.disposable_template { "dvm" } else { "qube" };
                format!("{name}\t{}\t{kind}", q.template)
            })
            .collect();
        Ok(lines.join("\n"))
    }

    fn definitions(&self) -> Result<std::collections::BTreeMap<String, Qube>> {
        qube::load(Path::new(QUBES))
    }

    /// Writes a definition after checking it reads back; atomic, so cellsd never sees half a file.
    fn save(&self, name: &str, q: &Qube) -> Result<()> {
        let text = qube::to_toml(q);
        qube::parse(name, &text)?;
        let path = Path::new(QUBES).join(format!("{name}.toml"));
        let new = path.with_extension("toml.new");
        fs::write(&new, text).and_then(|()| fs::rename(&new, &path)).map_err(|e| e.to_string())?;
        if let Err(e) = self.write_colours() {
            eprintln!("{e}");
        }
        self.firewall_changed();
        Ok(())
    }

    fn create(&self, name: &str, template: &str, label: &str, options: &[&str]) -> Result<String> {
        let all = self.definitions()?;
        if all.contains_key(name) {
            return Err(format!("{name} already exists"));
        }
        let mut text = format!("id = {}\nlabel = \"{label}\"\n", qube::free_id(&all)?);
        if !template.is_empty() {
            text += &format!("template = \"{template}\"\n");
        }
        for option in options {
            let (key, value) = option.split_once('=').ok_or("options are key=value")?;
            text += &format!("{key} = {}\n", toml_value(key, value)?);
        }
        let q = qube::parse(name, &text)?;
        if !q.standalone && !self.paths.template(&q).is_file() {
            return Err(format!("there is no template {template}"));
        }
        self.save(name, &q).map(|()| format!("created {name} with id {}", q.id))
    }

    fn clone_qube(&self, from: &str, to: &str) -> Result<String> {
        let all = self.definitions()?;
        let mut q = all.get(from).cloned().ok_or(format!("no qube named {from}"))?;
        if all.contains_key(to) {
            return Err(format!("{to} already exists"));
        }
        if self.state().running.contains_key(from) {
            return Err(format!("stop {from} first, so its home is copied in a consistent state"));
        }
        q.id = qube::free_id(&all)?;
        q.autostart = false;
        qube::parse(to, &qube::to_toml(&q))?;
        let source = self.paths.private(from, false);
        if source.exists() {
            run("cp", &["--reflink=auto", "--sparse=always", "--", &text(&source), &text(&self.paths.private(to, false))])?;
        }
        self.save(to, &q).map(|()| format!("cloned {from} to {to} with id {}", q.id))
    }

    /// label, network (the doc's netvm), bridge, memory, vcpus, nested, autostart, template, disposable_template.
    /// Labels and firewall rules apply at once; the rest at the next start.
    fn set(&self, name: &str, key: &str, value: &str) -> Result<String> {
        let mut text = qube::to_toml(self.definitions()?.get(name).ok_or(format!("no qube named {name}"))?);
        if matches!(key, "id" | "firewall") {
            return Err(format!("{key} cannot be set this way"));
        }
        let value = toml_value(key, value)?;
        let mut lines: Vec<String> = text.lines().filter(|l| !l.starts_with(&format!("{key} ="))).map(String::from).collect();
        if !value.is_empty() {
            lines.push(format!("{key} = {value}"));
        }
        text = lines.join("\n") + "\n";
        let q = qube::parse(name, &text)?;
        self.save(name, &q)?;
        let running = self.state().running.contains_key(name);
        Ok(if running && key != "label" { format!("{name}: {key} applies at the next start") } else { String::new() })
    }

    fn set_firewall(&self, name: &str, rules: &[&str]) -> Result<String> {
        let mut q = self.definitions()?.remove(name).ok_or(format!("no qube named {name}"))?;
        q.firewall = rules.iter().map(|r| r.to_string()).collect();
        self.save(name, &q).map(|()| String::new())
    }

    fn remove(&self, name: &str) -> Result<String> {
        if self.state().running.contains_key(name) {
            return Err(format!("stop {name} first"));
        }
        self.definitions()?.remove(name).ok_or(format!("no qube named {name}"))?;
        fs::remove_file(Path::new(QUBES).join(format!("{name}.toml"))).map_err(|e| e.to_string())?;
        let private = self.paths.private(name, false);
        if private.exists() {
            // Kept, not deleted: removing a qube must not lose its owner's files by accident.
            let kept = private.with_extension(format!("removed-{}", std::process::id()));
            fs::rename(&private, &kept).map_err(|e| e.to_string())?;
            return Ok(format!("removed {name}; its home is kept as {}", kept.display()));
        }
        Ok(format!("removed {name}"))
    }

    fn firewall_changed(&self) {
        *self.firewall_dirty.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.firewall_wake.notify_all();
    }

    /// Sends every qube's rules to sys-firewall, which replaces all of them at once.
    fn push_firewall(&self) -> Result<()> {
        let rules = qube::firewall_rules(self.definitions()?.values());
        let mut firewall = stream::connect(SYS_FIREWALL_CID, FIREWALL_PORT).map_err(|e| format!("sys-firewall: {e}"))?;
        stream::handshake_timeout(&firewall, true).map_err(|e| e.to_string())?;
        firewall.write_all((rules.join("\n") + "\n").as_bytes()).map_err(|e| e.to_string())?;
        firewall.shutdown(std::net::Shutdown::Write).map_err(|e| e.to_string())?;
        let mut answer = String::new();
        io::Read::read_to_string(&mut firewall, &mut answer).map_err(|e| e.to_string())?;
        if answer.trim() == "ok" { Ok(()) } else { Err(format!("sys-firewall refused the rules: {}", answer.trim())) }
    }

    /// At start, after every change, and every 30 seconds in case sys-firewall restarted with no rules.
    fn firewall_loop(&self) {
        let mut last: Option<Result<()>> = None;
        loop {
            let result = self.push_firewall();
            if last.as_ref() != Some(&result) {
                match &result {
                    Ok(()) => eprintln!("firewall: rules sent to sys-firewall"),
                    Err(e) => eprintln!("firewall: {e}"),
                }
            }
            last = Some(result);
            let dirty = self.firewall_dirty.lock().unwrap_or_else(|e| e.into_inner());
            let (mut dirty, _) = self.firewall_wake.wait_timeout_while(dirty, Duration::from_secs(30), |d| !*d).unwrap_or_else(|e| e.into_inner());
            *dirty = false;
        }
    }

    /// Border colours for niri, one rule per qube and one per possible disposable's template colour.
    fn write_colours(&self) -> Result<()> {
        let mut rules = String::new();
        for (name, q) in qube::load(Path::new(QUBES))? {
            let who = if q.disposable_template { "disp[0-9]+".to_owned() } else { name };
            let c = q.label.colour();
            rules += &format!("window-rule {{\n    match app-id=r#\"^cells\\.{who}\\.\"#\n    border {{ on; width 4; active-color \"{c}\"; inactive-color \"{c}80\"; }}\n}}\n");
        }
        fs::write(format!("{RUNTIME}/niri.kdl"), rules).map_err(|e| e.to_string())
    }

    fn control(&self, connection: UnixStream) -> io::Result<()> {
        let mut reader = BufReader::new(connection.try_clone()?);
        let mut writer = connection;
        let Some(words) = control::receive(&mut reader)? else { return Ok(()) };
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let answer = match words[..] {
            ["session"] => {
                if let Err(e) = self.write_colours() {
                    eprintln!("{e}");
                }
                control::send(&mut writer, &["ok"])?;
                *self.session.lock().unwrap_or_else(|e| e.into_inner()) = Some(Session { write: writer, read: reader });
                for (name, _) in qube::load(Path::new(QUBES)).unwrap_or_default().into_iter().filter(|(_, q)| q.autostart) {
                    if let Err(e) = self.start(&name) {
                        eprintln!("autostart: {e}");
                    }
                }
                return Ok(());
            }
            ["list"] => self.list(),
            ["menu"] => self.menu(),
            ["usb-list"] => self.usb_list(),
            ["usb-attach", busid, qube] => self.usb_attach(busid, qube).map(|()| String::new()),
            ["usb-detach", busid] => self.usb_detach(busid).map(|()| String::new()),
            ["create", name, template, label, ref options @ ..] => self.create(name, template, label, options),
            ["clone", from, to] => self.clone_qube(from, to),
            ["set", name, key, value] => self.set(name, key, value),
            ["firewall", name, ref rules @ ..] => self.set_firewall(name, rules),
            ["remove", name] => self.remove(name),
            ["start", name] => self.start(name).and_then(|()| {
                let standalone = self.state().running.get(name).is_some_and(|r| r.qube.standalone);
                if standalone { Ok(String::new()) } else { self.agent(name).map(|_| String::new()) }
            }),
            ["stop", name] => self.stop(name).map(|()| String::new()),
            // The host's own shell in a qube (cellctl run). No other service: the copies below have a policy of their own.
            ["call", name, service] if service == "cells.Shell" => match self.call(name, service) {
                Ok((name, agent)) => {
                    control::send(&mut writer, &["ok"])?;
                    let _ = stream::splice(writer, agent);
                    broker::Host::done(self, &name);
                    return Ok(());
                }
                Err(e) => Err(e),
            },
            // Files from the host into a qube's Incoming/host-N, through its file-copy receiver.
            ["copy-to", name] => match self.host_copy("cells.HostCopyTo", "host", name).and_then(|()| self.call(name, "cells.Filecopy")) {
                Ok((name, agent)) => {
                    control::send(&mut writer, &["ok"])?;
                    let _ = stream::splice(writer, agent);
                    broker::Host::done(self, &name);
                    return Ok(());
                }
                Err(e) => Err(e),
            },
            // One file from a qube, asked for by the host's user. Its bytes go to cellctl unread, at most MAX_TO_HOST.
            ["copy-from", name, path] if !path.is_empty() && path.len() <= 4096 => {
                match self.host_copy("cells.HostCopyFrom", name, "host").and_then(|()| self.call(name, "cells.HostSend")) {
                    Ok((name, mut agent)) => {
                        control::send(&mut writer, &["ok"])?;
                        let sent = agent.write_all(format!("{path}\n").as_bytes()).and_then(|()| agent.shutdown(std::net::Shutdown::Write));
                        if sent.is_ok() {
                            // One byte more than the limit, so that cellctl can tell a file that is too large.
                            let _ = io::copy(&mut (&agent).take(files::MAX_TO_HOST + 64), &mut writer);
                        }
                        broker::Host::done(self, &name);
                        return Ok(());
                    }
                    Err(e) => Err(e),
                }
            }
            _ => Err("unknown request".into()),
        };
        match answer {
            Ok(body) => {
                control::send(&mut writer, &["ok"])?;
                writer.write_all(body.as_bytes())
            }
            Err(e) => control::send(&mut writer, &["error", &e.replace(['\t', '\n'], " ")]),
        }
    }

    /// The host runs a service in a qube, starting it if needed. `@dispvm:NAME` is a new disposable from NAME.
    /// cells.HostCopyTo and cells.HostCopyFrom: the policy, and the owner's answer when it says ask.
    fn host_copy(&self, service: &str, source: &str, target: &str) -> Result<()> {
        let policy = Policy::load(Path::new(POLICY)).map_err(|e| format!("refused, the policy has an error: {e}"))?;
        let verdict = match policy.decide(service, source, target) {
            Action::Allow => Ok(()),
            Action::Ask if broker::Host::ask(self, service, source, target) => Ok(()),
            Action::Ask => Err("refused by the user".to_owned()),
            Action::Deny => Err("refused by policy".to_owned()),
        };
        eprintln!("{service} {source} -> {target}: {}", verdict.as_ref().map_or_else(|e| e.as_str(), |()| "allowed"));
        verdict
    }

    fn call(&self, name: &str, service: &str) -> Result<(String, UnixStream)> {
        let name = match name.strip_prefix("@dispvm:") {
            Some(template) => self.start_disposable(template)?,
            None => {
                if !self.state().running.contains_key(name) {
                    self.start(name)?;
                }
                name.to_owned()
            }
        };
        let agent = self.agent(&name).and_then(|a| broker::serve(a, service, "host"));
        agent.map(|a| (name.clone(), a)).inspect_err(|_| broker::Host::done(self, &name))
    }
}

impl broker::Host for Daemon {
    fn name_of(&self, cid: u32) -> Option<String> {
        self.state().running.iter().find(|(_, r)| qube::cid(r.qube.id) == cid).map(|(name, _)| name.clone())
    }
    fn policy(&self) -> Result<Policy> {
        Policy::load(Path::new(POLICY))
    }
    fn ask(&self, service: &str, source: &str, target: &str) -> bool {
        self.ask_session(&["ask", service, source, target]).is_ok_and(|a| a.get(1).is_some_and(|w| w == "yes"))
    }
    fn connect(&self, source: &str, target: &str) -> Result<(String, UnixStream)> {
        let name = if target == NEW_DISPOSABLE {
            let all = qube::load(Path::new(QUBES))?;
            // The caller's own choice, else the first disposable template by name. A disposable's caller is its
            // template's choice too: disposables are not in qubes.d.
            let caller = all.get(source).or_else(|| self.state().running.get(source).and_then(|r| all.values().find(|q| q.id == r.qube.id)));
            let template = match caller.and_then(|q| q.default_dispvm.clone()) {
                Some(t) if all.get(&t).is_some_and(|q| q.disposable_template) => t,
                Some(t) => return Err(format!("{source}'s default_dispvm {t} is not a disposable template")),
                None => all.iter().find(|(_, q)| q.disposable_template).map(|(n, _)| n.clone()).ok_or("no disposable template")?,
            };
            self.start_disposable(&template)?
        } else {
            // A disposable cannot be started by name, only `@dispvm`.
            if !self.state().running.contains_key(target) {
                self.start(target)?;
            }
            target.to_owned()
        };
        match self.agent(&name) {
            Ok(agent) => Ok((name, agent)),
            Err(e) => {
                broker::Host::done(self, &name);
                Err(e)
            }
        }
    }
    fn done(&self, target: &str) {
        if self.state().running.get(target).is_some_and(|r| r.disposable) {
            if let Err(e) = self.stop(target) {
                eprintln!("{e}");
            }
        }
    }
    fn log(&self, line: &str) {
        eprintln!("{line}");
    }
}

/// Units are named by id: the id also picks the qube's host user, cells-qID. Standalone qubes (QEMU) have a unit of
/// their own, which allows writable executable memory for Mesa's software rendering.
fn unit(id: u8, standalone: bool) -> String {
    if standalone { format!("cells-standalone@{id}.service") } else { format!("cells-qube@{id}.service") }
}
fn user(id: u8) -> String {
    format!("cells-q{id}")
}
fn args_file(id: u8) -> PathBuf {
    Path::new(RUNTIME).join(format!("q{id}.args"))
}

fn listen() -> io::Result<UnixListener> {
    if fs::symlink_metadata(SOCKET).is_ok_and(|m| m.file_type().is_socket()) {
        fs::remove_file(SOCKET)?;
    }
    let listener = UnixListener::bind(SOCKET)?;
    // The directory's setgid bit gives it the group cells-desktop.
    fs::set_permissions(SOCKET, fs::Permissions::from_mode(0o660))?;
    Ok(listener)
}

fn main() {
    let daemon = Arc::new_cyclic(|me| Daemon {
        me: me.clone(),
        paths: Paths::default(),
        state: Mutex::default(),
        ended: Condvar::new(),
        session: Mutex::new(None),
        firewall_dirty: Mutex::new(false),
        firewall_wake: Condvar::new(),
    });
    let firewall = daemon.clone();
    thread::spawn(move || firewall.firewall_loop());
    let (forward, ask) = (daemon.clone(), daemon.clone());
    thread::spawn(move || forward.input_loop());
    thread::spawn(move || ask.input_ask_loop());
    let (control, guests) = match listen().and_then(|c| Ok((c, VsockListener::bind_with_cid_port(VMADDR_CID_ANY, HOST_PORT)?))) {
        Ok(both) => both,
        Err(e) => {
            eprintln!("cellsd: {e}");
            exit(1);
        }
    };
    // Problems with the files should be in the log at start, not only at the first use.
    if let Err(e) = Policy::load(Path::new(POLICY)) {
        eprintln!("policy: {e}. Every call between qubes is denied until this is fixed.");
    }
    if let Err(e) = daemon.write_colours() {
        eprintln!("qubes: {e}");
    }
    let broker = daemon.clone();
    thread::spawn(move || loop {
        match guests.accept() {
            Ok((connection, peer)) => {
                let broker = broker.clone();
                thread::spawn(move || broker::handle(&*broker, peer.cid(), stream::from_vsock(connection)));
            }
            Err(e) => {
                eprintln!("vsock: {e}");
                thread::sleep(Duration::from_secs(1));
            }
        }
    });
    for connection in control.incoming().flatten() {
        let daemon = daemon.clone();
        thread::spawn(move || daemon.control(connection));
    }
}
