//! Sockets between host and guests. Everything here works on any stream socket, so tests use socket pairs.
use std::{
    io::{self, Read, Write},
    net::Shutdown,
    os::{
        fd::{FromRawFd, IntoRawFd},
        unix::net::UnixStream,
    },
    thread,
    time::Duration,
};

use vsock::{VsockAddr, VsockStream};

/// std's UnixStream only issues plain socket calls, so it can carry a vsock connection as well.
pub fn from_vsock(stream: VsockStream) -> UnixStream {
    // SAFETY: into_raw_fd gives up ownership of a valid, open socket.
    unsafe { UnixStream::from_raw_fd(stream.into_raw_fd()) }
}

pub fn connect(cid: u32, port: u32) -> io::Result<UnixStream> {
    let stream = from_vsock(VsockStream::connect(&VsockAddr::new(cid, port))?);
    Ok(stream)
}

/// Copy both ways until both sides are done. Returns bytes sent from a to b and from b to a.
pub fn splice(a: UnixStream, b: UnixStream) -> io::Result<(u64, u64)> {
    let (a2, b2) = (a.try_clone()?, b.try_clone()?);
    let back = thread::spawn(move || one_way(b2, a2));
    let there = one_way(a, b);
    let back = back.join().map_err(|_| io::Error::other("copy thread panicked"))?;
    Ok((there, back))
}

fn one_way(mut from: UnixStream, mut to: UnixStream) -> u64 {
    let mut total = 0;
    let mut buffer = vec![0; 64 * 1024];
    let clean = loop {
        match from.read(&mut buffer) {
            Ok(0) => break true,
            Ok(n) if to.write_all(&buffer[..n]).is_ok() => total += n as u64,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            _ => break false,
        }
    };
    if clean {
        let _ = to.shutdown(Shutdown::Write);
    } else {
        // One side is gone: do not leave the other direction waiting for it.
        let _ = (to.shutdown(Shutdown::Both), from.shutdown(Shutdown::Both));
    }
    total
}

/// A peer that connects and then says nothing must not hold a thread forever.
pub fn handshake_timeout(stream: &UnixStream, on: bool) -> io::Result<()> {
    let limit = on.then_some(Duration::from_secs(5));
    stream.set_read_timeout(limit)?;
    stream.set_write_timeout(limit)
}
