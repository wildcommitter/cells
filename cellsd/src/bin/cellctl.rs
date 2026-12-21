//! Command line for the logged-in user, and the helper in the graphical session.
use std::{
    collections::HashMap,
    env,
    io::{self, BufReader, Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    path::Path,
    process::{exit, Child, Command},
    thread,
    time::{Duration, Instant},
};

use cells::{
    control::{self, SOCKET},
    qube::valid_name,
};

const USAGE: &str = "usage: cellctl COMMAND

  list                     all qubes and whether they run
  start NAME               start a qube and wait until it is ready
  stop NAME                shut a qube down
  run NAME COMMAND...      run a shell command in a qube, starting it if needed
  run @dispvm:NAME CMD...  the same in a new disposable, deleted when the command ends
  session                  helper for the desktop session; niri starts it";

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match words[..] {
        ["list"] | ["start" | "stop", _] => request(&words).and_then(|(mut reader, _)| {
            let mut text = String::new();
            reader.read_to_string(&mut text)?;
            let rows: Vec<Vec<&str>> = text.lines().map(|l| l.split('\t').collect()).collect();
            for row in &rows {
                println!("{}", row.iter().map(|c| format!("{c:<18}")).collect::<String>().trim_end());
            }
            Ok(())
        }),
        ["run", name, ref command @ ..] if !command.is_empty() => shell(name, &command.join(" ")),
        ["session"] => session(),
        _ => {
            eprintln!("{USAGE}");
            exit(2);
        }
    };
    if let Err(e) = result {
        eprintln!("cellctl: {e}");
        exit(1);
    }
}

fn request(words: &[&str]) -> io::Result<(BufReader<UnixStream>, UnixStream)> {
    let mut socket = UnixStream::connect(SOCKET).map_err(|e| io::Error::new(e.kind(), format!("cellsd is not reachable: {e}")))?;
    control::send(&mut socket, words)?;
    let mut reader = BufReader::new(socket.try_clone()?);
    match control::receive(&mut reader)? {
        Some(answer) if answer[0] == "ok" => Ok((reader, socket)),
        Some(answer) => Err(io::Error::other(answer[1..].join(" "))),
        None => Err(io::Error::other("cellsd closed the connection")),
    }
}

fn shell(name: &str, command: &str) -> io::Result<()> {
    let (mut from, mut to) = request(&["call", name, "cells.Shell"])?;
    to.write_all(format!("{command}\n").as_bytes())?;
    to.shutdown(Shutdown::Write)?;
    // Output of a qube on a host terminal: escape sequences could rewrite the screen or worse.
    let mut buffer = [0; 8192];
    let mut out = io::stdout();
    loop {
        let n = from.read(&mut buffer)?;
        if n == 0 {
            return Ok(());
        }
        let safe: Vec<u8> = buffer[..n].iter().map(|&b| if (b' '..=b'~').contains(&b) || b == b'\n' || b == b'\t' { b } else { b'_' }).collect();
        out.write_all(&safe)?;
        out.flush()?;
    }
}

/// Makes window sockets and shows questions. It runs in the session because only it can reach the compositor.
fn session() -> io::Result<()> {
    let (mut reader, mut socket) = request(&["session"])?;
    let runtime = env::var("XDG_RUNTIME_DIR").map_err(io::Error::other)?;
    let mut windows: HashMap<String, Child> = HashMap::new();
    while let Some(words) = control::receive(&mut reader)? {
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let sockets = |name: &str| (format!("{runtime}/cells-{name}"), format!("/run/cells/windows/{name}"));
        match words[..] {
            ["window", name] if valid_name(name) => {
                let (up, down) = sockets(name);
                let _ = (std::fs::remove_file(&up), std::fs::remove_file(&down));
                let child = Command::new("cells-wlctx").args([&up, name, "cells-wlproxy", &down, &up, name]).spawn()?;
                windows.insert(name.into(), child);
                let ready = wait_for(Path::new(&down));
                control::send(&mut socket, if ready { &["ok"] } else { &["error", "the window channel did not open"] })?;
            }
            ["close", name] => {
                if let Some(mut child) = windows.remove(name) {
                    let (up, down) = sockets(name);
                    let _ = (child.kill(), child.wait(), std::fs::remove_file(up), std::fs::remove_file(down));
                }
                control::send(&mut socket, &["ok"])?;
            }
            ["ask", service, source, target] => {
                let answer = if ask(service, source, target)? { "yes" } else { "no" };
                control::send(&mut socket, &["ok", answer])?;
            }
            _ => control::send(&mut socket, &["error", "unknown request"])?,
        }
    }
    Ok(())
}

fn wait_for(path: &Path) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !path.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    path.exists()
}

/// Drawn on the overlay layer, which qubes cannot use. No answer within 30 seconds means no.
fn ask(service: &str, source: &str, target: &str) -> io::Result<bool> {
    let yes = format!("{}/cells-yes", env::var("XDG_RUNTIME_DIR").map_err(io::Error::other)?);
    let _ = std::fs::remove_file(&yes);
    let message = format!("Allow {service} from [{source}] to [{target}]?");
    let mut bar = Command::new("swaynag")
        .args(["--layer", "overlay", "--type", "warning", "--dismiss-button", "Deny", "--message", &message])
        .args(["--button-dismiss-no-terminal", "Allow", &format!("touch {yes}")])
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(30);
    while bar.try_wait()?.is_none() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
    }
    let _ = (bar.kill(), bar.wait());
    thread::sleep(Duration::from_millis(100)); // the button's command runs on its own
    Ok(std::fs::remove_file(&yes).is_ok())
}
