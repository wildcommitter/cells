//! Command line for the logged-in user, and the helper in the graphical session.
use std::{
    collections::HashMap,
    env,
    io::{self, BufReader, Read, Write},
    net::Shutdown,
    os::unix::{fs::OpenOptionsExt, net::UnixStream},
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
  create NAME TEMPLATE LABEL [KEY=VALUE]...
                           a new qube, for example: create bank fedora-work green network=on
  create NAME --standalone --iso FILE LABEL [KEY=VALUE]...
                           a full VM that boots FILE from /var/lib/cells/isos into its own disk,
                           for example: create qubes --standalone --iso Qubes-R4.3.0-x86_64.iso red nested=on
  set NAME iso ''           detach the ISO once the system is installed
  set NAME default_dispvm T  disposables opened from NAME start from T ('' for the default)
  set NAME private_gb N     grow a qube's private volume (/home) at its next start; it never shrinks
  clone FROM TO            a copy of a stopped qube, home included
  set NAME KEY VALUE       label, network, bridge, memory, vcpus, nested, autostart, template
  set-label NAME LABEL     the same as set NAME label LABEL
  set-netvm NAME on|off    the same as set NAME network on|off
  set-bridge NAME on|off   the same as set NAME bridge on|off: a second card on the lab network of sys-bridge
  firewall NAME RULE...    replace its firewall rules, for example: firewall work 'tcp dport 25 drop'
  remove NAME              forget a stopped qube; its home is kept
  start NAME               start a qube and wait until it is ready
  stop NAME                shut a qube down
  run NAME COMMAND...      run a shell command in a qube, starting it if needed
  run @dispvm:NAME CMD...  the same in a new disposable, deleted when the command ends
  copy                     take the text from the focused qube's clipboard (Ctrl+Shift+C)
  paste                    give it to the focused qube, once (Ctrl+Shift+V)
  session                  helper for the desktop session; niri starts it";

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match words[..] {
        ["set-label", name, label] => print_request(&["set", name, "label", label]),
        ["set-netvm", name, value] => print_request(&["set", name, "network", value]),
        ["set-bridge", name, value] => print_request(&["set", name, "bridge", value]),
        ["create", name, "--standalone", "--iso", iso, label, ref rest @ ..] => {
            let iso = format!("iso={iso}");
            print_request(&[&["create", name, "", label, "standalone=on", &iso][..], rest].concat())
        }
        ["create", _, _, _, ..] | ["clone", _, _] | ["set", _, _, _] | ["firewall", _, ..] | ["remove", _] => print_request(&words),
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
        ["copy"] => copy(),
        ["paste"] => paste(),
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

fn print_request(words: &[&str]) -> io::Result<()> {
    let (mut reader, _) = request(words)?;
    let mut text = String::new();
    reader.read_to_string(&mut text)?;
    if !text.is_empty() {
        println!("{text}");
    }
    Ok(())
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

fn runtime() -> io::Result<String> {
    env::var("XDG_RUNTIME_DIR").map_err(io::Error::other)
}

fn clipboard_socket(name: &str) -> io::Result<String> {
    Ok(format!("{}/cells-{name}.clipboard", runtime()?))
}

/// The qube of the focused window. The host sets app_ids, so a qube cannot pass for another.
fn focused() -> io::Result<String> {
    let window = Command::new("niri").args(["msg", "--json", "focused-window"]).output()?;
    let window: serde_json::Value = serde_json::from_slice(&window.stdout).map_err(io::Error::other)?;
    let name = window["app_id"].as_str().and_then(|id| id.strip_prefix("cells.")).and_then(|id| id.split('.').next());
    name.filter(|n| valid_name(n)).map(String::from).ok_or_else(|| io::Error::other("the focused window is not a qube's"))
}

fn clipboard(verb: &[u8], text: &[u8]) -> io::Result<Vec<u8>> {
    let mut socket = UnixStream::connect(clipboard_socket(&focused()?)?)?;
    socket.write_all(verb)?;
    socket.write_all(text)?;
    socket.shutdown(Shutdown::Write)?;
    let mut answer = Vec::new();
    socket.read_to_end(&mut answer)?;
    Ok(answer)
}

fn copy() -> io::Result<()> {
    let text = clipboard(b"g", b"")?;
    if text.is_empty() {
        return Err(io::Error::other("no text on that qube's clipboard"));
    }
    // Text only: anything else stays in its qube.
    String::from_utf8(text.clone()).map_err(|_| io::Error::other("the clipboard is not text"))?;
    let buffer = format!("{}/cells-clipboard", runtime()?);
    let _ = std::fs::remove_file(&buffer);
    std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(buffer)?.write_all(&text)
}

fn paste() -> io::Result<()> {
    let target = focused()?; // before the text is used up
    let buffer = format!("{}/cells-clipboard", runtime()?);
    let text = std::fs::read(&buffer).map_err(|_| io::Error::other("nothing was copied"))?;
    std::fs::remove_file(&buffer)?;
    match clipboard(b"p", &text)?.as_slice() {
        b"ok\n" => Ok(()),
        _ => Err(io::Error::other(format!("{target} did not take the text"))),
    }
}

/// Makes window sockets and shows questions. It runs in the session because only it can reach the compositor.
fn session() -> io::Result<()> {
    let (mut reader, mut socket) = request(&["session"])?;
    let runtime = runtime()?;
    let mut windows: HashMap<String, Child> = HashMap::new();
    while let Some(words) = control::receive(&mut reader)? {
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let sockets = |name: &str| (format!("{runtime}/cells-{name}"), format!("/run/cells/windows/{name}"));
        match words[..] {
            ["window", name] if valid_name(name) => {
                let (up, down) = sockets(name);
                let _ = (std::fs::remove_file(&up), std::fs::remove_file(&down));
                let child = Command::new("cells-wlctx").args([&up, name, "cells-wlproxy", &down, &up, name, &clipboard_socket(name)?]).spawn()?;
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
    let yes = format!("{}/cells-yes", runtime()?);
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
