//! File copy between qubes. The sender is not trusted: the receiver checks every name and only ever
//! creates new files and directories, inside a directory made for this one transfer.
//!
//! Stream: entries of kind (1 byte: d, f, x), name length (u16), name, and for files a size (u64) and the
//! data; then `e`. Numbers are big-endian. `x` is an executable file. The receiver answers `ok\n`.
use std::{
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Component, Path, PathBuf},
};

const MAX_NAME: usize = 4096;
/// The largest file a qube may send the host (cellctl copy-from).
pub const MAX_TO_HOST: u64 = 1 << 30;
const MAX_ENTRIES: u32 = 1_000_000;

fn bad(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}

pub fn send(paths: &[PathBuf], out: &mut impl Write) -> io::Result<()> {
    for path in paths {
        let name = path.file_name().ok_or_else(|| bad("path has no name"))?;
        send_one(path, Path::new(name), out)?;
    }
    out.write_all(b"e")?;
    out.flush()
}

fn send_one(path: &Path, name: &Path, out: &mut impl Write) -> io::Result<()> {
    let info = fs::symlink_metadata(path)?;
    let text = name.to_str().ok_or_else(|| bad("name is not UTF-8"))?;
    let mut header = |kind: u8| -> io::Result<()> {
        out.write_all(&[kind])?;
        out.write_all(&u16::try_from(text.len()).map_err(|_| bad("name too long"))?.to_be_bytes())?;
        out.write_all(text.as_bytes())
    };
    if info.is_dir() {
        header(b'd')?;
        let mut entries: Vec<_> = fs::read_dir(path)?.collect::<io::Result<_>>()?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            send_one(&entry.path(), &name.join(entry.file_name()), out)?;
        }
    } else if info.is_file() {
        let file = File::open(path)?;
        let size = file.metadata()?.len();
        header(if info.permissions().mode() & 0o100 != 0 { b'x' } else { b'f' })?;
        out.write_all(&size.to_be_bytes())?;
        if io::copy(&mut file.take(size), out)? != size {
            return Err(bad("file shrank while it was being sent"));
        }
    } else {
        eprintln!("skipped {}: not a file or directory", path.display());
    }
    Ok(())
}

/// Receives into a new directory `base/SOURCE-N` and returns it.
pub fn receive(base: &Path, source: &str, from: &mut impl Read) -> io::Result<PathBuf> {
    fs::create_dir_all(base)?;
    let mut private = DirBuilder::new();
    private.mode(0o700);
    let root = (1..10_000)
        .map(|n| base.join(format!("{source}-{n}")))
        .find_map(|dir| match private.create(&dir) {
            Ok(()) => Some(Ok(dir)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => None,
            Err(e) => Some(Err(e)),
        })
        .ok_or_else(|| bad("too many transfers"))??;
    for _ in 0..MAX_ENTRIES {
        let kind = read::<1>(from)?[0];
        if kind == b'e' {
            return Ok(root);
        }
        let mut name = vec![0; usize::from(u16::from_be_bytes(read(from)?))];
        from.read_exact(&mut name)?;
        let path = root.join(checked(&name)?);
        match kind {
            b'd' => private.create(&path)?,
            b'f' | b'x' => {
                let size = u64::from_be_bytes(read(from)?);
                let mode = if kind == b'x' { 0o700 } else { 0o600 };
                // create_new never follows or replaces anything that is already there.
                let mut file = OpenOptions::new().write(true).create_new(true).mode(mode).open(&path)?;
                if io::copy(&mut from.by_ref().take(size), &mut file)? != size {
                    return Err(bad("the transfer was cut off"));
                }
            }
            _ => return Err(bad("unknown entry")),
        }
    }
    Err(bad("too many files"))
}

fn read<const N: usize>(from: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    from.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// A relative path that stays inside the transfer and shows as what it is.
fn checked(name: &[u8]) -> io::Result<&Path> {
    let text = std::str::from_utf8(name).map_err(|_| bad("name is not UTF-8"))?;
    let misleading = |c: char| c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}');
    let path = Path::new(text);
    let plain = path.components().all(|c| matches!(c, Component::Normal(_)));
    if text.is_empty() || text.len() > MAX_NAME || text.chars().any(misleading) || !plain {
        return Err(bad("refused a file name"));
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cells-files-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn entry(kind: u8, name: &[u8], data: Option<&[u8]>) -> Vec<u8> {
        let mut out = vec![kind];
        out.extend((name.len() as u16).to_be_bytes());
        out.extend(name);
        if let Some(data) = data {
            out.extend((data.len() as u64).to_be_bytes());
            out.extend(data);
        }
        out
    }

    #[test]
    fn files_arrive_as_sent_and_never_mix_with_earlier_ones() {
        let dir = temp("roundtrip");
        fs::create_dir_all(dir.join("docs/sub")).unwrap();
        fs::write(dir.join("docs/a.txt"), "hello").unwrap();
        fs::write(dir.join("docs/sub/run"), "#!/bin/sh").unwrap();
        // setuid shows that such bits never cross; build sandboxes forbid setting it, so plain 0755 there.
        let run = dir.join("docs/sub/run");
        fs::set_permissions(&run, fs::Permissions::from_mode(0o4755)).or_else(|_| fs::set_permissions(&run, fs::Permissions::from_mode(0o755))).unwrap();
        std::os::unix::fs::symlink("/etc/shadow", dir.join("docs/link")).unwrap();
        let mut stream = Vec::new();
        send(&[dir.join("docs")], &mut stream).unwrap();
        let base = dir.join("in");
        let first = receive(&base, "work", &mut &stream[..]).unwrap();
        let second = receive(&base, "work", &mut &stream[..]).unwrap();
        assert_ne!(first, second);
        assert_eq!(fs::read_to_string(first.join("docs/a.txt")).unwrap(), "hello");
        let mode = |p: &str| fs::metadata(first.join(p)).unwrap().permissions().mode() & 0o7777;
        assert_eq!((mode("docs/a.txt"), mode("docs/sub/run"), mode("docs")), (0o600, 0o700, 0o700));
        assert!(fs::symlink_metadata(first.join("docs/link")).is_err(), "links are not sent");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_hostile_sender_cannot_escape_or_overwrite() {
        let dir = temp("hostile");
        fs::write(dir.join("victim"), "safe").unwrap();
        for name in [&b"../victim"[..], b"/etc/passwd", b"a/../../victim", b"", b".", b"..", b"a\nb", b"\xff", "x\u{202e}gpj.exe".as_bytes()] {
            let stream = entry(b'f', name, Some(b"evil"));
            assert!(receive(&dir.join("in"), "work", &mut &stream[..]).is_err(), "{name:?}");
        }
        let twice = [entry(b'f', b"a", Some(b"1")), entry(b'f', b"a", Some(b"2"))].concat();
        assert!(receive(&dir.join("in"), "work", &mut &twice[..]).is_err());
        let under_file = [entry(b'f', b"a", Some(b"1")), entry(b'f', b"a/b", Some(b"2"))].concat();
        assert!(receive(&dir.join("in"), "work", &mut &under_file[..]).is_err());
        assert!(receive(&dir.join("in"), "work", &mut &entry(b'l', b"a", None)[..]).is_err(), "unknown kind");
        assert_eq!(fs::read_to_string(dir.join("victim")).unwrap(), "safe");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_cut_off_transfer_is_an_error() {
        let dir = temp("cut");
        let mut stream = entry(b'f', b"a", Some(b"12345"));
        stream.truncate(stream.len() - 2);
        assert!(receive(&dir, "work", &mut &stream[..]).is_err());
        assert!(receive(&dir, "work", &mut &entry(b'f', b"a", Some(b"12345"))[..]).is_err(), "no end marker");
        fs::remove_dir_all(&dir).unwrap();
    }
}
