//! The first line on a vsock connection, in both directions. After it, the stream belongs to the service.
//!
//! ```text
//! guest -> host:   call SERVICE TARGET\n    the host knows the source from the connection's CID
//! host -> guest:   serve SERVICE SOURCE\n
//! answer:          ok\n  or  denied\n  or  failed\n
//! ```
use std::io::{self, Read};

use crate::qube::{valid_name, Result};

pub const HOST_PORT: u32 = 6000;
pub const AGENT_PORT: u32 = 5001;
/// Longest first line. Guests are not trusted to send a newline.
const MAX_LINE: usize = 256;

/// Service names become file names in the target qube.
pub fn valid_service(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name.as_bytes()[0].is_ascii_alphabetic()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        && !name.contains("..")
}

/// Reads up to the newline and not one byte further: what follows is the service's data.
pub fn read_line(from: &mut impl Read) -> io::Result<String> {
    let mut line = Vec::new();
    let mut byte = [0];
    loop {
        from.read_exact(&mut byte)?;
        if byte[0] == b'\n' {
            break;
        }
        if line.len() == MAX_LINE || !(b' '..=b'~').contains(&byte[0]) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "bad request line"));
        }
        line.push(byte[0]);
    }
    Ok(String::from_utf8(line).expect("checked to be ASCII"))
}

/// `VERB SERVICE QUBE`, with every part checked.
pub fn parse<'a>(verb: &str, line: &'a str) -> Result<(&'a str, &'a str)> {
    let mut words = line.split(' ');
    let (Some(v), Some(service), Some(qube), None) = (words.next(), words.next(), words.next(), words.next()) else {
        return Err("bad request".into());
    };
    if v != verb || !valid_service(service) || !(valid_name(qube) || qube == crate::policy::NEW_DISPOSABLE) {
        return Err("bad request".into());
    }
    Ok((service, qube))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaves_the_data_after_the_line() {
        let mut stream = &b"call cells.Filecopy personal\nDATA"[..];
        let line = read_line(&mut stream).unwrap();
        assert_eq!(parse("call", &line), Ok(("cells.Filecopy", "personal")));
        assert_eq!(stream, b"DATA");
    }

    #[test]
    fn endless_and_binary_lines_are_refused() {
        assert!(read_line(&mut io::repeat(b'a')).is_err());
        assert!(read_line(&mut &b"call \x00\n"[..]).is_err());
        assert!(read_line(&mut &b"no newline"[..]).is_err());
    }

    #[test]
    fn nothing_unexpected_reaches_a_path_or_a_policy() {
        for bad in ["call ../../bin/sh work", "call a..b work", "call cells.X ../x", "call cells.X", "call cells.X a b", "serve cells.X work", "call  work", "call cells.X @anyvm"] {
            assert!(parse("call", bad).is_err(), "{bad}");
        }
        assert!(parse("call", "call cells.OpenURL @dispvm").is_ok());
    }
}
