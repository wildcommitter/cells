//! Inside every qube, as the ordinary user.
//!
//! ```text
//! cells-agent serve                       run services the host asks for (systemd)
//! cells-agent call SERVICE TARGET [CMD]   ask another qube for a service; CMD, or this terminal, talks to it
//! cells-agent copy TARGET FILE...         send files
//! cells-agent receive                     the cells.Filecopy service
//! cells-agent open FILE                   view or edit a copy in a new disposable; changes come back
//! cells-agent open-url URL                open a web address in a new disposable
//! cells-agent mount QUBE [--read-only]  mount QUBE's ~/Shared at ~/Shared/QUBE (sshfs through cellsd)
//! cells-agent ssh-proxy QUBE              an SSH agent socket here whose keys stay in QUBE
//! cells-agent forward-unix PATH           the other end: connect the call to a local socket
//! ```
use std::{
    env, fs,
    io::{self, Read, Write},
    os::{
        fd::{AsFd, OwnedFd},
        unix::{fs::OpenOptionsExt, net::UnixStream, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::{exit, Command, Stdio},
    thread,
};

use cells::{
    files,
    request::{self, AGENT_PORT, HOST_PORT},
    stream,
};
use vsock::{VsockListener, VMADDR_CID_ANY, VMADDR_CID_HOST};

/// The first directory lets the qube's owner replace or add services.
const SERVICES: [&str; 2] = ["/etc/cells/rpc", "/usr/lib/cells/rpc"];

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match words[..] {
        ["serve"] => serve(),
        ["call", service, target, ref command @ ..] => call(service, target, command),
        ["copy", target, ref paths @ ..] if !paths.is_empty() => copy(target, paths),
        ["receive"] => receive(),
        ["open", path] => open_file(path),
        ["open-url", url] => open_url(url),
        ["mount", qube] => mount(qube, false),
        ["mount", qube, "--read-only"] => mount(qube, true),
        ["ssh-proxy", qube] => ssh_proxy(qube),
        ["forward-unix", path] => forward_unix(path),
        // sys-usb only (cells.InputEvents): its keyboards, mice and tablets, for the host desktop (cells::input).
        ["input-events"] => input_events(),
        _ => {
            eprintln!("usage: cells-agent serve | call SERVICE TARGET [CMD...] | copy TARGET FILE... | receive\n       | open FILE | open-url URL | mount QUBE [--read-only] | ssh-proxy QUBE | forward-unix PATH");
            exit(2);
        }
    };
    if let Err(e) = result {
        eprintln!("cells-agent: {e}");
        exit(1);
    }
}

fn serve() -> io::Result<()> {
    let listener = VsockListener::bind_with_cid_port(VMADDR_CID_ANY, AGENT_PORT)?;
    loop {
        let (connection, peer) = listener.accept()?;
        if peer.cid() == VMADDR_CID_HOST {
            thread::spawn(move || serve_one(stream::from_vsock(connection)));
        }
    }
}

fn serve_one(mut host: UnixStream) {
    let _ = stream::handshake_timeout(&host, true);
    let line = request::read_line(&mut host).unwrap_or_default();
    let program = request::parse("serve", &line).ok().and_then(|(service, source)| {
        let path = SERVICES.iter().map(|d| Path::new(d).join(service)).find(|p| p.is_file())?;
        Some((path, source.to_owned()))
    });
    let Some((path, source)) = program else {
        let _ = host.write_all(b"failed\n");
        return;
    };
    let _ = (host.write_all(b"ok\n"), stream::handshake_timeout(&host, false));
    let run = || -> io::Result<()> {
        let (input, output): (OwnedFd, OwnedFd) = (host.try_clone()?.into(), host.try_clone()?.into());
        let mut child = Command::new(&path).env("CELLS_SOURCE", &source).stdin(input).stdout(output).spawn()?;
        // Our copies must go, or the other side never sees the end of the stream.
        child.wait()?;
        host.shutdown(std::net::Shutdown::Both)
    };
    if let Err(e) = run() {
        eprintln!("cells-agent: {}: {e}", path.display());
    }
}

fn open(service: &str, target: &str) -> io::Result<UnixStream> {
    let mut host = stream::connect(VMADDR_CID_HOST, HOST_PORT)?;
    host.write_all(format!("call {service} {target}\n").as_bytes())?;
    match request::read_line(&mut host)?.as_str() {
        "ok" => Ok(host),
        _ => Err(io::Error::new(io::ErrorKind::PermissionDenied, "request refused")),
    }
}

fn call(service: &str, target: &str, command: &[&str]) -> io::Result<()> {
    let mut host = open(service, target)?;
    if let [program, args @ ..] = command {
        let input: OwnedFd = host.try_clone()?.into();
        return Err(Command::new(program).args(args).stdin(input).stdout(Stdio::from(OwnedFd::from(host))).exec());
    }
    let mut up = host.try_clone()?;
    thread::spawn(move || {
        let _ = io::copy(&mut io::stdin(), &mut up);
        let _ = up.shutdown(std::net::Shutdown::Write);
    });
    io::copy(&mut host, &mut io::stdout())?;
    Ok(())
}

fn copy(target: &str, paths: &[&str]) -> io::Result<()> {
    // Canonical paths, so that `.` and `..` have a name.
    let paths: Vec<PathBuf> = paths.iter().map(fs::canonicalize).collect::<io::Result<_>>()?;
    let mut host = open("cells.Filecopy", target)?;
    files::send(&paths, &mut io::BufWriter::new(&host))?;
    host.shutdown(std::net::Shutdown::Write)?;
    let mut answer = String::new();
    (&mut host).take(64).read_to_string(&mut answer)?;
    if answer == "ok\n" { Ok(()) } else { Err(io::Error::other("the other qube did not accept the files")) }
}

fn receive() -> io::Result<()> {
    let source = env::var("CELLS_SOURCE").map_err(io::Error::other)?;
    let home = env::var("HOME").map_err(io::Error::other)?;
    files::receive(&Path::new(&home).join("Incoming"), &source, &mut io::BufReader::new(io::stdin()))?;
    io::stdout().write_all(b"ok\n")
}

/// Largest file that goes to a disposable and back.
const MAX_OPEN: u64 = 1 << 30;

fn open_file(path: &str) -> io::Result<()> {
    let path = fs::canonicalize(path)?;
    let original = fs::read(&path)?;
    if original.len() as u64 > MAX_OPEN {
        return Err(io::Error::other("the file is too large"));
    }
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let mut dispvm = open("cells.OpenInVM", "@dispvm")?;
    dispvm.write_all(format!("{}\n", name.replace('\n', " ")).as_bytes())?;
    dispvm.write_all(&original)?;
    dispvm.shutdown(std::net::Shutdown::Write)?;
    // Waits until the viewer is closed and the disposable sends the file back.
    let mut back = Vec::new();
    (&mut dispvm).take(MAX_OPEN + 1).read_to_end(&mut back)?;
    if back.is_empty() || back == original || back.len() as u64 > MAX_OPEN {
        return Ok(());
    }
    // Never half-written: a new file next to it, then rename.
    let new = path.with_file_name(format!(".{name}.cells-new"));
    fs::write(&new, &back)?;
    fs::rename(&new, &path)?;
    eprintln!("cells-agent: {} was changed in the disposable", path.display());
    Ok(())
}

fn open_url(url: &str) -> io::Result<()> {
    if !(url.starts_with("https://") || url.starts_with("http://")) || url.len() > 4096 || url.chars().any(char::is_control) {
        return Err(io::Error::other("only http and https addresses"));
    }
    let mut dispvm = open("cells.OpenURL", "@dispvm")?;
    dispvm.write_all(format!("{url}\n").as_bytes())?;
    dispvm.shutdown(std::net::Shutdown::Write)?;
    // The disposable lives as long as the browser: this returns when it is closed.
    io::copy(&mut dispvm, &mut io::sink())?;
    Ok(())
}

/// Every connection to the socket becomes one call to `qube`, so each use can be asked for.
fn ssh_proxy(qube: &str) -> io::Result<()> {
    let runtime = env::var("XDG_RUNTIME_DIR").map_err(io::Error::other)?;
    let socket = Path::new(&runtime).join("ssh-agent.sock");
    let _ = fs::remove_file(&socket);
    let listener = std::os::unix::net::UnixListener::bind(&socket)?;
    eprintln!("cells-agent: SSH_AUTH_SOCK={}", socket.display());
    for local in listener.incoming() {
        let (local, qube) = (local?, qube.to_owned());
        thread::spawn(move || match open("cells.SshAgent", &qube) {
            Ok(remote) => {
                let _ = stream::splice(local, remote);
            }
            Err(e) => eprintln!("cells-agent: ssh agent in {qube}: {e}"),
        });
    }
    Ok(())
}

fn forward_unix(path: &str) -> io::Result<()> {
    let local = UnixStream::connect(path)?;
    // stdin and stdout are the same socket from the host.
    let host = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    stream::splice(host, local)?;
    Ok(())
}

/// sshfs speaks SFTP on its standard input and output (passive mode); the call connects them to the storage qube's
/// sftp-server. The host passes bytes, and the policy for cells.Sftp or cells.SftpRead decides who may mount.
fn mount(qube: &str, read_only: bool) -> io::Result<()> {
    if !cells::qube::valid_name(qube) {
        return Err(io::Error::other("not a qube name"));
    }
    let home = env::var("HOME").map_err(io::Error::other)?;
    let point = Path::new(&home).join("Shared").join(qube);
    fs::create_dir_all(&point)?;
    let service = if read_only { "cells.SftpRead" } else { "cells.Sftp" };
    let host = open(service, qube)?;
    let mut options = String::from("passive,idmap=user");
    if read_only {
        options.push_str(",ro");
    }
    let (input, output): (OwnedFd, OwnedFd) = (host.try_clone()?.into(), host.into());
    // In passive mode sshfs stays in the foreground for as long as the folder is mounted. It runs on in the
    // background, in a session of its own, and this returns once the mount is there.
    let mut sshfs = Command::new("setsid")
        .args(["sshfs", "-f", "-o", &options, &format!("{qube}:"), &point.to_string_lossy()])
        .stdin(input)
        .stdout(output)
        .stderr(Stdio::null())
        .spawn()?;
    let mounted = || fs::read_to_string("/proc/self/mounts").is_ok_and(|m| m.lines().any(|l| l.split(' ').nth(1) == point.to_str()));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while !mounted() {
        if sshfs.try_wait()?.is_some() || std::time::Instant::now() > deadline {
            let _ = sshfs.kill();
            return Err(io::Error::other("sshfs could not mount the folder"));
        }
        thread::sleep(std::time::Duration::from_millis(50));
    }
    eprintln!("cells-agent: {qube}'s shared folder is at {}; unmount with fusermount3 -u", point.display());
    Ok(())
}

/// sys-usb's keyboards, mice and tablets as cells::input records on stdout, for the host's cells-input. Each device is
/// grabbed, so nothing in sys-usb reads it too, and tablets are scaled to 0..=ABS_MAX. Checked every second for new
/// ones; at most 16 at a time.
fn input_events() -> io::Result<()> {
    use cells::input::{Kind, Record, ABS_MAX, ADD, EVENT, EV_ABS, REMOVE};
    use std::{collections::HashMap, os::fd::AsRawFd, time::{Duration, Instant}};

    // <linux/input.h>: EVIOCGBIT(ev, len), EVIOCGABS(axis), EVIOCGRAB.
    let ioc_read = |nr: u64, size: u64| (2u64 << 30) | (size << 16) | (0x45 << 8) | nr;
    let bits = |fd: i32, ev: u64| -> [u8; 96] {
        let mut b = [0u8; 96];
        unsafe { libc::ioctl(fd, ioc_read(0x20 + ev, 96) as _, b.as_mut_ptr()) };
        b
    };
    let has = |b: &[u8; 96], n: usize| b[n / 8] >> (n % 8) & 1 == 1;
    let classify = |fd: i32| -> Option<Kind> {
        let (keys, rels, abses) = (bits(fd, 1), bits(fd, 2), bits(fd, 3));
        if has(&keys, 30) && has(&keys, 44) && has(&keys, 57) {
            Some(Kind::Keyboard) // KEY_A, KEY_Z, KEY_SPACE
        } else if has(&rels, 0) && has(&rels, 1) && has(&keys, 0x110) {
            Some(Kind::Mouse) // REL_X, REL_Y, BTN_LEFT
        } else if has(&abses, 0) && has(&abses, 1) && (has(&keys, 0x110) || has(&keys, 0x14a)) {
            Some(Kind::Tablet) // ABS_X, ABS_Y, BTN_LEFT or BTN_TOUCH
        } else {
            None
        }
    };
    let range = |fd: i32, axis: u64| -> (i32, i32) {
        let mut info = [0i32; 6]; // value, minimum, maximum, fuzz, flat, resolution
        unsafe { libc::ioctl(fd, ioc_read(0x40 + axis, 24) as _, info.as_mut_ptr()) };
        (info[1], info[2].max(info[1] + 1))
    };
    struct Device {
        file: fs::File,
        id: u8,
        ranges: [(i32, i32); 2],
    }
    let mut devices: HashMap<PathBuf, Device> = HashMap::new();
    let mut next = 0u8;
    let mut out = io::stdout().lock();
    let mut scanned = Instant::now() - Duration::from_secs(10);
    loop {
        if scanned.elapsed() >= Duration::from_secs(1) {
            scanned = Instant::now();
            for entry in fs::read_dir("/dev/input")?.flatten() {
                let path = entry.path();
                let name = entry.file_name();
                if !name.to_string_lossy().starts_with("event") || devices.contains_key(&path) || devices.len() >= 16 {
                    continue;
                }
                let Ok(file) = fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(&path) else { continue };
                let fd = file.as_raw_fd();
                let Some(kind) = classify(fd) else { continue };
                // EVIOCGRAB: this proxy alone gets its events.
                unsafe { libc::ioctl(fd, ((1u64 << 30) | (4 << 16) | (0x45 << 8) | 0x90) as _, 1i32) };
                let ranges = [range(fd, 0), range(fd, 1)];
                let id = next;
                next = next.wrapping_add(1);
                out.write_all(&Record { op: ADD, device: id, kind: kind as u8, kind_type: 0, code: 0, value: 0 }.encode())?;
                devices.insert(path, Device { file, id, ranges });
            }
            out.flush()?;
        }
        let paths: Vec<PathBuf> = devices.keys().cloned().collect();
        let mut fds: Vec<libc::pollfd> =
            paths.iter().map(|p| libc::pollfd { fd: devices[p].file.as_raw_fd(), events: libc::POLLIN, revents: 0 }).collect();
        unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, 500) };
        for (path, fd) in paths.iter().zip(&fds) {
            if fd.revents == 0 {
                continue;
            }
            let device = devices.get_mut(path).expect("listed");
            let mut buffer = [0u8; 24 * 64];
            match device.file.read(&mut buffer) {
                Ok(n) if n > 0 => {
                    // struct input_event: time (16 bytes), type, code, value.
                    // chunks_exact, not as_chunks: the guests' toolchain does not have it yet.
                    #[allow(clippy::chunks_exact_to_as_chunks)]
                    for e in buffer[..n].chunks_exact(24) {
                        let kind_type = u16::from_ne_bytes([e[16], e[17]]);
                        let code = u16::from_ne_bytes([e[18], e[19]]);
                        let mut value = i32::from_ne_bytes([e[20], e[21], e[22], e[23]]);
                        if kind_type == EV_ABS && code < 2 {
                            let (lo, hi) = device.ranges[code as usize];
                            value = ((value.clamp(lo, hi) - lo) as i64 * ABS_MAX as i64 / (hi - lo) as i64) as i32;
                        }
                        out.write_all(&Record { op: EVENT, device: device.id, kind: 0, kind_type, code, value }.encode())?;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                _ => {
                    let id = device.id;
                    devices.remove(path);
                    out.write_all(&Record { op: REMOVE, device: id, kind: 0, kind_type: 0, code: 0, value: 0 }.encode())?;
                }
            }
        }
        out.flush()?;
    }
}
