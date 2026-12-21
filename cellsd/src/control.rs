//! The host's own socket, `/run/cells/control.sock`, between cellsd and the logged-in user.
//!
//! One line of words, tab-separated so that a command may contain spaces. The answer is `ok` or
//! `error TEXT`, and then whatever the verb produces.
use std::io::{self, BufRead, Write};

pub const SOCKET: &str = "/run/cells/control.sock";
const MAX_LINE: u64 = 64 * 1024;

pub fn send(to: &mut impl Write, words: &[&str]) -> io::Result<()> {
    if words.iter().any(|w| w.contains(['\t', '\n'])) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "tabs and newlines are not supported"));
    }
    to.write_all(format!("{}\n", words.join("\t")).as_bytes())?;
    to.flush()
}

/// None at the end of the stream.
pub fn receive(from: &mut impl BufRead) -> io::Result<Option<Vec<String>>> {
    let mut line = String::new();
    if io::Read::take(&mut *from, MAX_LINE).read_line(&mut line)? == 0 {
        return Ok(None);
    }
    let line = line.strip_suffix('\n').ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "line too long"))?;
    Ok(Some(line.split('\t').map(str::to_owned).collect()))
}
