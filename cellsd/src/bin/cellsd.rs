//! Host daemon: starts and stops qubes and brokers calls between them.
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, BufReader, Write},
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
    launch::{self, Paths},
    policy::{Policy, NEW_DISPOSABLE},
    qube::{self, Qube, Result, DISPOSABLE_IDS},
    request::{valid_service, AGENT_PORT, HOST_PORT},
    stream,
};
use vsock::{VsockListener, VMADDR_CID_ANY};

const QUBES: &str = "/etc/cells/qubes.d";
const POLICY: &str = "/etc/cells/policy.d";
const RUNTIME: &str = "/run/cells";
const PRIVATE_SIZE: u64 = 10 << 30; // sparse
const START_LIMIT: Duration = Duration::from_secs(30);
const STOP_LIMIT: Duration = Duration::from_secs(20);

struct Running {
    qube: Qube,
    disposable: bool,
}

#[derive(Default)]
struct State {
    running: HashMap<String, Running>,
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
            let (daemon, name, unit) = (self.me.upgrade().ok_or("shutting down")?, name.to_owned(), unit(qube.id));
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
            File::create(&new).and_then(|f| f.set_len(PRIVATE_SIZE)).map_err(|e| format!("private volume: {e}"))?;
            run("mkfs.ext4", &["-q", "-F", "-L", "private", "-E", "lazy_itable_init=1,root_owner=0:0", &text(&new)])?;
            fs::rename(&new, &private).map_err(|e| e.to_string())?;
        }
        // Each qube's VMM runs as a user of its own, so it can open only its own disks and window socket.
        let owner = format!("{0}:{0}", user(qube.id));
        run("chown", &[&owner, "--", &root, &text(&private)])?;
        run("chmod", &["0600", "--", &root, &text(&private)])?;
        if qube.network {
            let (tap, mac, ip) = (qube::tap(qube.id), qube::mac(qube.id), qube::address(qube.id).to_string());
            run("/usr/libexec/cells/net", &["attach", "cells-down", &tap, &mac, &ip, "leaf", &user(qube.id)])?;
        }
        self.ask_session(&["window", name])?;
        // The session made the socket; only this qube's user may connect to it.
        let socket = text(&self.paths.window(name));
        run("chgrp", &[&user(qube.id), "--", &socket])?;
        run("chmod", &["0660", "--", &socket])?;
        let args = launch::arguments(&self.paths, name, qube, disposable).join("\n");
        let file = args_file(qube.id);
        fs::write(&file, args + "\n").map_err(|e| e.to_string())?;
        run("chown", &[&user(qube.id), "--", &text(&file)])
    }

    /// Undo `prepare`, however far it got.
    fn clean(&self, name: &str) {
        let (network, id, disposable) = match self.state().running.get(name) {
            Some(r) => (r.qube.network, r.qube.id, r.disposable),
            None => return,
        };
        let _ = self.ask_session(&["close", name]);
        if network && Path::new("/sys/class/net").join(qube::tap(id)).exists() {
            if let Err(e) = run("/usr/libexec/cells/net", &["detach", &qube::tap(id)]) {
                eprintln!("{name}: {e}");
            }
        }
        let _ = (fs::remove_file(self.paths.root(name)), fs::remove_file(args_file(id)));
        if disposable {
            let _ = fs::remove_file(self.paths.private(name, true));
        }
        self.state().running.remove(name);
        self.ended.notify_all();
        eprintln!("{name}: stopped");
    }

    /// Asks the qube to shut down, so that its file system is clean, and insists after a while.
    fn stop(&self, name: &str) -> Result<()> {
        let id = self.state().running.get(name).map(|r| r.qube.id).ok_or(format!("{name} is not running"))?;
        let _ = stream::connect(qube::cid(id), AGENT_PORT + 1);
        let wait = |limit| {
            let gone = |s: &mut State| s.running.contains_key(name);
            let (state, _) = self.ended.wait_timeout_while(self.state(), limit, gone).unwrap_or_else(|e| e.into_inner());
            !state.running.contains_key(name)
        };
        if wait(STOP_LIMIT) {
            return Ok(());
        }
        eprintln!("{name}: did not shut down, stopping it");
        run("systemctl", &["stop", &unit(id)])?;
        if wait(STOP_LIMIT) { Ok(()) } else { Err(format!("{name} does not stop")) }
    }

    /// Connects to a qube's agent, waiting for it to boot.
    fn agent(&self, name: &str) -> Result<UnixStream> {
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
            ["start", name] => self.start(name).and_then(|()| self.agent(name)).map(|_| String::new()),
            ["stop", name] => self.stop(name).map(|()| String::new()),
            ["call", name, service] if valid_service(service) => match self.call(name, service) {
                Ok((name, agent)) => {
                    control::send(&mut writer, &["ok"])?;
                    let _ = stream::splice(writer, agent);
                    broker::Host::done(self, &name);
                    return Ok(());
                }
                Err(e) => Err(e),
            },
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
    fn connect(&self, target: &str) -> Result<(String, UnixStream)> {
        let name = if target == NEW_DISPOSABLE {
            let defaults = qube::load(Path::new(QUBES))?;
            let (template, _) = defaults.iter().find(|(_, q)| q.disposable_template).ok_or("no disposable template")?;
            self.start_disposable(template)?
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

/// Units are named by id: the id also picks the qube's host user, cells-qID.
fn unit(id: u8) -> String {
    format!("cells-qube@{id}.service")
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
    });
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
