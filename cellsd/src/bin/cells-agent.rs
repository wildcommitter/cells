//! Inside every qube, as the ordinary user.
//!
//! ```text
//! cells-agent serve                       run services the host asks for (systemd)
//! cells-agent call SERVICE TARGET [CMD]   ask another qube for a service; CMD, or this terminal, talks to it
//! cells-agent copy TARGET FILE...         send files
//! cells-agent receive                     the cells.Filecopy service
//! ```
use std::{
    env, fs,
    io::{self, Read, Write},
    os::{
        fd::OwnedFd,
        unix::{net::UnixStream, process::CommandExt},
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
        _ => {
            eprintln!("usage: cells-agent serve | call SERVICE TARGET [CMD...] | copy TARGET FILE... | receive");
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
