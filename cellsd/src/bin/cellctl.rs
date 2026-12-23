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
    apps,
    control::{self, SOCKET},
    qube::valid_name,
};

const USAGE: &str = "usage: cellctl COMMAND

  list                     all qubes and whether they run
  create NAME TEMPLATE LABEL [KEY=VALUE]...
                           a new qube, for example: create bank fedora-work green network=on
  create NAME --standalone --iso FILE LABEL [KEY=VALUE]...
                           a full VM that boots FILE from /var/lib/cells/isos into its own disk,
                           for example: create qubes --standalone --iso Qubes-R4.3.0-x86_64.iso red nested=on iommu=on
  set NAME iso ''           detach the ISO once the system is installed
  set NAME default_dispvm T  disposables opened from NAME start from T ('' for the default)
  set NAME private_gb N     grow a qube's private volume (/home) at its next start; it never shrinks
  clone FROM TO            a copy of a stopped qube, home included
  usb list                 sys-usb's devices: BUSID, VENDOR:PRODUCT, what it says it is, and the qube it is lent to
  usb attach BUSID QUBE    lend a device to a qube (started if needed); it leaves sys-usb over USB/IP
  usb detach BUSID         give it back to sys-usb
  launch QUBE TEMPLATE APP  run a program from the template's menu in QUBE (or @dispvm:NAME); the launcher uses it
  set NAME KEY VALUE       label, network, bridge, memory, vcpus, nested, autostart, template, audio, microphone
                           (off unless set; needs audio); for standalone
                           qubes also iommu: a virtual IOMMU and Intel cards, for a hypervisor inside
  set-label NAME LABEL     the same as set NAME label LABEL
  set-netvm NAME on|off    the same as set NAME network on|off
  set-bridge NAME on|off   the same as set NAME bridge on|off: a second card on the lab network of sys-bridge
  firewall NAME RULE...    replace its firewall rules, for example: firewall work 'tcp dport 25 drop'
  remove NAME              forget a stopped qube; its home is kept
  start NAME               start a qube and wait until it is ready
  stop NAME                shut a qube down
  run NAME COMMAND...      run a shell command in a qube, starting it if needed
  copy-to NAME FILE...     copy files from the host into the qube's ~/Incoming/host-N (policy: cells.HostCopyTo)
  copy-from NAME PATH      copy one file from the qube to ~/QubeIncoming/NAME/ here (policy: cells.HostCopyFrom);
                           it is the qube's data: open it with care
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
        ["copy-to", name, ref paths @ ..] if !paths.is_empty() => copy_to(name, paths),
        ["copy-from", name, path] => copy_from(name, path),
        ["usb", "list"] => print_request(&["usb-list"]),
        // Started by the session for a qube with audio: see cells::sound.
        ["sound-relay", listen] => pipewire_socket().and_then(|target| cells::sound::serve(Path::new(listen), &target)),
        ["usb", "attach", busid, qube] => print_request(&["usb-attach", busid, qube]),
        ["usb", "detach", busid] => print_request(&["usb-detach", busid]),
        ["launch", target, template, id] => launch(target, template, id),
        ["copy"] => copy(),
        ["paste"] => paste(),
        ["session"] => keep_session(),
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

/// Files into a qube, in the file-copy stream its receiver checks (cells::files).
fn copy_to(name: &str, paths: &[&str]) -> io::Result<()> {
    let paths: Vec<std::path::PathBuf> = paths.iter().map(std::path::PathBuf::from).collect();
    let (mut from, mut to) = request(&["copy-to", name])?;
    cells::files::send(&paths, &mut to)?;
    to.shutdown(Shutdown::Write)?;
    let mut answer = String::new();
    (&mut from).take(16).read_to_string(&mut answer)?;
    if answer.trim() != "ok" {
        return Err(io::Error::other(format!("{name} did not take the files")));
    }
    println!("sent to {name}: ~/Incoming/host-N");
    Ok(())
}

/// One file from a qube. Its bytes are written unread, under a name made here from the path asked for, never one the
/// qube chose, in a folder of the qube's own; the file is new, not executable, and at most MAX_TO_HOST.
fn copy_from(name: &str, path: &str) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    if !valid_name(name) {
        return Err(io::Error::other("bad qube name"));
    }
    let (mut from, _to) = request(&["copy-from", name, path])?;
    let mut status = Vec::new();
    for _ in 0..16 {
        let mut b = [0u8];
        if from.read(&mut b)? == 0 || b[0] == b'\n' {
            break;
        }
        status.push(b[0]);
    }
    if status != b"ok" {
        return Err(io::Error::other(format!("{name} has no such file, or did not send it")));
    }
    let base: String = Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
        .chars().filter(|c| c.is_ascii_alphanumeric() || "._-".contains(*c)).take(100).collect();
    let base = if base.is_empty() || base.starts_with('.') { format!("file{base}") } else { base };
    let dir = Path::new(&env::var("HOME").map_err(io::Error::other)?).join("QubeIncoming").join(name);
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
    let (mut file, target) = (1..1000)
        .map(|n| if n == 1 { dir.join(&base) } else { dir.join(format!("{base}-{n}")) })
        .find_map(|p| std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&p).ok().map(|f| (f, p)))
        .ok_or_else(|| io::Error::other("too many files of that name"))?;
    let copied = io::copy(&mut (&mut from).take(cells::files::MAX_TO_HOST + 1), &mut file);
    match copied {
        Ok(n) if n <= cells::files::MAX_TO_HOST => {
            println!("{}", target.display());
            Ok(())
        }
        Ok(_) => {
            let _ = std::fs::remove_file(&target);
            Err(io::Error::other("the file is larger than 1 GiB: not kept"))
        }
        Err(e) => {
            let _ = std::fs::remove_file(&target);
            Err(e)
        }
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

/// Runs a program listed in a template's menu. The command comes from the manifest in the image,
/// never from the caller, so a launcher entry names only the qube, the template and the program.
fn launch(target: &str, template: &str, id: &str) -> io::Result<()> {
    let qube = target.strip_prefix("@dispvm:").unwrap_or(target);
    if !valid_name(qube) {
        return Err(io::Error::other(format!("bad qube name {target}")));
    }
    let list = apps::load(template).map_err(io::Error::other)?;
    let app = list.iter().find(|a| a.id == id).ok_or_else(|| io::Error::other(format!("{template} has no program {id}")))?;
    shell(target, &app.exec)
}

/// Where the launcher's entries go: the user's own applications directory, which the XDG spec lets
/// override system entries of the same name.
fn applications() -> io::Result<std::path::PathBuf> {
    let data = env::var("XDG_DATA_HOME").ok().filter(|d| !d.is_empty()).map(std::path::PathBuf::from);
    let data = match data {
        Some(d) => d,
        None => Path::new(&env::var("HOME").map_err(io::Error::other)?).join(".local/share"),
    };
    Ok(data.join("applications"))
}

const MARK: &str = "X-Cells-Generated=true";
/// Host programs that stay in the launcher: the shell's own settings. Everything else on the host is hidden.
const HOST_KEEP: &[&str] = &["dev.noctalia.Noctalia.desktop"];

fn desktop_value(s: &str) -> String {
    s.replace('\\', "\\\\")
}

/// The launcher's entries for MENU (cellsd's `menu` answer): every program of every qube's template, a
/// disposable entry per program of each disposable template, and a start entry per standalone qube.
fn menu_entries(menu: &str, host_apps: &[String]) -> std::collections::BTreeMap<String, String> {
    let mut files = std::collections::BTreeMap::new();
    let rows: Vec<Vec<&str>> = menu.lines().map(|l| l.split('\t').collect()).filter(|r: &Vec<&str>| r.len() == 3).collect();
    let dvms = rows.iter().filter(|r| r[2] == "dvm").count();
    let entry = |name: String, exec: String, icon: String, qube: &str| {
        format!("[Desktop Entry]\nType=Application\nName={}\nExec={exec}\nIcon={icon}\nX-Cells-Qube={qube}\n{MARK}\n", desktop_value(&name))
    };
    for row in &rows {
        let (name, template, kind) = (row[0], row[1], row[2]);
        if !valid_name(name) {
            continue;
        }
        if kind == "standalone" {
            files.insert(format!("cells-{name}-start.desktop"), entry(format!("[{name}] Start"), format!("cellctl start {name}"), "computer".into(), name));
            continue;
        }
        let Ok(list) = apps::load(template) else { continue };
        let icons = apps::dir(template).map(|d| d.join("icons")).unwrap_or_default();
        for app in list {
            let icon = app.icon.as_ref().map(|i| icons.join(i).display().to_string()).unwrap_or_else(|| "application-x-executable".into());
            let id = &app.id;
            files.insert(
                format!("cells-{name}-{id}"),
                entry(format!("[{name}] {}", app.name), format!("cellctl launch {name} {template} {id}"), icon.clone(), name),
            );
            if kind == "dvm" {
                let label = if dvms > 1 { format!("[dispvm {name}] {}", app.name) } else { format!("[dispvm] {}", app.name) };
                files.insert(format!("cells-dispvm-{name}-{id}"), entry(label, format!("cellctl launch @dispvm:{name} {template} {id}"), icon, "@dispvm"));
            }
        }
    }
    for id in host_apps.iter().filter(|id| !HOST_KEEP.contains(&id.as_str())) {
        files.insert(id.clone(), format!("[Desktop Entry]\nType=Application\nName=hidden\nNoDisplay=true\n{MARK}\n"));
    }
    files
}

fn host_apps() -> Vec<String> {
    let mut ids = Vec::new();
    for dir in ["/usr/share/applications", "/usr/local/share/applications"] {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let id = entry.file_name().to_string_lossy().into_owned();
            if id.ends_with(".desktop") && !id.starts_with("cells-") {
                ids.push(id);
            }
        }
    }
    ids
}

/// Writes the launcher's entries and removes the ones it wrote before that are gone. Only files carrying
/// the mark are ever removed: anything the user put there stays.
fn sync_menu(menu: &str) -> io::Result<()> {
    let dir = applications()?;
    std::fs::create_dir_all(&dir)?;
    let files = menu_entries(menu, &host_apps());
    for (name, text) in &files {
        let path = dir.join(name);
        if std::fs::read_to_string(&path).ok().as_deref() != Some(text.as_str()) {
            let tmp = dir.join(format!(".{name}.tmp"));
            std::fs::write(&tmp, text)?;
            std::fs::rename(&tmp, &path)?;
        }
    }
    for entry in std::fs::read_dir(&dir)?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !files.contains_key(&name) && std::fs::read_to_string(entry.path()).is_ok_and(|t| t.lines().any(|l| l == MARK)) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    Ok(())
}

/// Keeps the launcher in step with the qubes: asks cellsd every few seconds, and rewrites on a change.
fn menu_loop() {
    let mut last = None;
    loop {
        let menu = request(&["menu"]).and_then(|(mut r, _)| {
            let mut text = String::new();
            r.read_to_string(&mut text).map(|_| text)
        });
        match menu {
            Ok(text) if last.as_ref() != Some(&text) => match sync_menu(&text) {
                Ok(()) => last = Some(text),
                Err(e) => eprintln!("cellctl: launcher entries: {e}"),
            },
            Ok(_) => {}
            Err(e) => eprintln!("cellctl: menu: {e}"),
        }
        thread::sleep(Duration::from_secs(5));
    }
}

fn runtime() -> io::Result<String> {
    env::var("XDG_RUNTIME_DIR").map_err(io::Error::other)
}

/// The desktop's PipeWire socket, as its own clients find it.
fn pipewire_socket() -> io::Result<std::path::PathBuf> {
    match env::var("PIPEWIRE_REMOTE") {
        Ok(remote) if remote.starts_with('/') => Ok(remote.into()),
        _ => Ok(Path::new(&runtime()?).join(env::var("PIPEWIRE_REMOTE").unwrap_or_else(|_| "pipewire-0".into()))),
    }
}

/// Made by the qube's proxy, which runs as a service of its own (cells-wlproxy@.service).
fn clipboard_socket(name: &str) -> io::Result<String> {
    Ok(format!("/run/cells/windows/{name}.clipboard"))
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
/// The desktop can be up before cellsd is (on first boot, the templates are still being unpacked), and cellsd can
/// restart: keep trying, and serve each new connection. The launcher entries are kept up to date throughout.
fn keep_session() -> io::Result<()> {
    thread::spawn(menu_loop);
    let mut said = false;
    loop {
        let mut windows = HashMap::new();
        match session(&mut windows) {
            Ok(()) => eprintln!("cellctl: cellsd ended the session; waiting for it"),
            Err(e) if !said => eprintln!("cellctl: session: {e}; trying again until cellsd is up"),
            Err(_) => {}
        }
        said = true;
        // The window channels of the old session lead nowhere now.
        for (_, mut child) in windows.drain() {
            let _ = (child.kill(), child.wait());
        }
        thread::sleep(Duration::from_secs(2));
    }
}

fn session(windows: &mut HashMap<String, Child>) -> io::Result<()> {
    let (mut reader, mut socket) = request(&["session"])?;
    eprintln!("cellctl: session open");
    while let Some(words) = control::receive(&mut reader)? {
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        // niri's restricted socket for the qube. Its proxy runs as a service of its own (cellsd starts it) and is the
        // only one that may connect; cells-wlctx stays here, holding the socket open, as long as the qube runs.
        let up = |name: &str| format!("/run/cells/windows/{name}.up");
        match words[..] {
            ["window", name] if valid_name(name) => {
                let _ = std::fs::remove_file(up(name));
                let child = Command::new("cells-wlctx").args([&up(name), name, "sleep", "infinity"]).spawn()?;
                windows.insert(name.into(), child);
                let ready = wait_for(Path::new(&up(name)));
                control::send(&mut socket, if ready { &["ok"] } else { &["error", "the window channel did not open"] })?;
            }
            // A qube with audio: its backend reaches PipeWire through a relay of this session, at a socket it can
            // reach (cellsd labels it with the qube's category). Kept with the window holders, under NAME.sound.
            ["sound", name] if valid_name(name) => {
                let relay = format!("/run/cells/sound/{name}.pw");
                let _ = std::fs::remove_file(&relay);
                let child = Command::new(env::current_exe()?).args(["sound-relay", &relay]).spawn()?;
                windows.insert(format!("{name}.sound"), child);
                let ready = wait_for(Path::new(&relay));
                control::send(&mut socket, if ready { &["ok"] } else { &["error", "the sound relay did not start"] })?;
            }
            ["close", name] => {
                if let Some(mut child) = windows.remove(name) {
                    let _ = (child.kill(), child.wait(), std::fs::remove_file(up(name)));
                }
                if let Some(mut child) = windows.remove(&format!("{name}.sound")) {
                    let _ = (child.kill(), child.wait(), std::fs::remove_file(format!("/run/cells/sound/{name}.pw")));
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

/// cells-wlctx makes the socket once niri answers. Right after login niri can be slow: 5 s was seen to be too short.
fn wait_for(path: &Path) -> bool {
    let deadline = Instant::now() + Duration::from_secs(15);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_entries_hide_host_programs_and_name_qubes() {
        let files = menu_entries("work\tfedora-work\tqube\nfull\t\tstandalone\nbad name\tx\tqube", &["foot.desktop".into(), "dev.noctalia.Noctalia.desktop".into()]);
        assert!(files["cells-full-start.desktop"].contains("Name=[full] Start\nExec=cellctl start full\n"));
        assert!(files["foot.desktop"].contains("NoDisplay=true"));
        assert!(!files.contains_key("dev.noctalia.Noctalia.desktop"));
        assert!(files.values().all(|t| t.lines().any(|l| l == MARK)));
        assert!(!files.keys().any(|k| k.contains("bad")));
    }
}
