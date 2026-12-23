//! The relay between a qube's sound backend and the desktop's PipeWire. The backend (vhost-device-sound, a user of
//! its own) cannot reach the PipeWire socket in the session's runtime directory, so `cellctl sound-relay`, in the
//! session, listens on a socket it can reach and connects each client to PipeWire. It parses nothing: it moves bytes
//! and the file descriptors that come with them (PipeWire passes shared memory that way), in both directions.
//! The backend has the rights of an ordinary PipeWire client, as Qubes' audio daemon does (THREAT_MODEL.md).
use std::{
    io,
    mem,
    net::Shutdown,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
        unix::{
            fs::PermissionsExt,
            net::{UnixListener, UnixStream},
        },
    },
    path::Path,
    ptr, thread,
};

/// PipeWire sends at most 28 file descriptors with one message.
const MAX_FDS: usize = 28;
const BUFFER: usize = 64 * 1024;

fn control_space() -> usize {
    unsafe { libc::CMSG_SPACE((MAX_FDS * mem::size_of::<RawFd>()) as u32) as usize }
}

/// One read: bytes, and the descriptors that came with them. Zero bytes means the other side closed.
fn receive(from: &UnixStream, buffer: &mut [u8]) -> io::Result<(usize, Vec<OwnedFd>)> {
    let mut control = vec![0u8; control_space()];
    let mut iov = libc::iovec { iov_base: buffer.as_mut_ptr().cast(), iov_len: buffer.len() };
    let mut message: libc::msghdr = unsafe { mem::zeroed() };
    message.msg_iov = &mut iov;
    message.msg_iovlen = 1;
    message.msg_control = control.as_mut_ptr().cast();
    message.msg_controllen = control.len() as _;
    let n = loop {
        let n = unsafe { libc::recvmsg(from.as_raw_fd(), &mut message, libc::MSG_CMSG_CLOEXEC) };
        if n >= 0 {
            break n as usize;
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    };
    let mut fds = Vec::new();
    unsafe {
        let mut header = libc::CMSG_FIRSTHDR(&message);
        while !header.is_null() {
            if (*header).cmsg_level == libc::SOL_SOCKET && (*header).cmsg_type == libc::SCM_RIGHTS {
                let bytes = (*header).cmsg_len as usize - libc::CMSG_LEN(0) as usize;
                let data = libc::CMSG_DATA(header).cast::<RawFd>();
                for i in 0..bytes / mem::size_of::<RawFd>() {
                    fds.push(OwnedFd::from_raw_fd(ptr::read_unaligned(data.add(i))));
                }
            }
            header = libc::CMSG_NXTHDR(&message, header);
        }
    }
    // Descriptors that did not fit would be lost silently, and the stream would no longer make sense.
    if message.msg_flags & libc::MSG_CTRUNC != 0 {
        return Err(io::Error::other("too many file descriptors in one message"));
    }
    Ok((n, fds))
}

/// Writes all the bytes; the descriptors go with the first of them, as they arrived.
fn send(to: &UnixStream, mut data: &[u8], fds: &[OwnedFd]) -> io::Result<()> {
    let mut control = vec![0u8; control_space()];
    let mut first = true;
    while !data.is_empty() {
        let mut iov = libc::iovec { iov_base: data.as_ptr() as *mut _, iov_len: data.len() };
        let mut message: libc::msghdr = unsafe { mem::zeroed() };
        message.msg_iov = &mut iov;
        message.msg_iovlen = 1;
        if first && !fds.is_empty() {
            let size = fds.len() * mem::size_of::<RawFd>();
            message.msg_control = control.as_mut_ptr().cast();
            message.msg_controllen = unsafe { libc::CMSG_SPACE(size as u32) } as _;
            unsafe {
                let header = libc::CMSG_FIRSTHDR(&message);
                (*header).cmsg_level = libc::SOL_SOCKET;
                (*header).cmsg_type = libc::SCM_RIGHTS;
                (*header).cmsg_len = libc::CMSG_LEN(size as u32) as _;
                let out = libc::CMSG_DATA(header).cast::<RawFd>();
                for (i, fd) in fds.iter().enumerate() {
                    ptr::write_unaligned(out.add(i), fd.as_raw_fd());
                }
            }
        }
        let n = unsafe { libc::sendmsg(to.as_raw_fd(), &message, libc::MSG_NOSIGNAL) };
        if n < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        first = false;
        data = &data[n as usize..];
    }
    Ok(())
}

/// One direction, until it closes.
fn pump(from: UnixStream, to: UnixStream) {
    let mut buffer = vec![0u8; BUFFER];
    loop {
        match receive(&from, &mut buffer) {
            Ok((0, _)) | Err(_) => break,
            Ok((n, fds)) => {
                if send(&to, &buffer[..n], &fds).is_err() {
                    break;
                }
            }
        }
    }
    let _ = (to.shutdown(Shutdown::Write), from.shutdown(Shutdown::Read));
}

/// Listens on `listen` (mode 0660, in a folder of group cells-desktop) and connects each client to `target`.
pub fn serve(listen: &Path, target: &Path) -> io::Result<()> {
    let _ = std::fs::remove_file(listen);
    let listener = UnixListener::bind(listen)?;
    std::fs::set_permissions(listen, std::fs::Permissions::from_mode(0o660))?;
    for client in listener.incoming() {
        let client = client?;
        let Ok(server) = UnixStream::connect(target) else {
            continue;
        };
        let (client2, server2) = (client.try_clone()?, server.try_clone()?);
        thread::spawn(move || pump(client, server));
        thread::spawn(move || pump(server2, client2));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs::File,
        io::{Read, Write},
        time::{Duration, Instant},
    };

    #[test]
    fn bytes_and_file_descriptors_cross_both_ways() {
        let dir = std::env::temp_dir().join(format!("cells-relay-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (listen, target) = (dir.join("relay"), dir.join("pipewire"));
        let pipewire = UnixListener::bind(&target).unwrap();
        let (l, t) = (listen.clone(), target.clone());
        thread::spawn(move || serve(&l, &t));
        let deadline = Instant::now() + Duration::from_secs(5);
        while !listen.exists() {
            assert!(Instant::now() < deadline, "the relay did not listen");
            thread::sleep(Duration::from_millis(10));
        }
        let client = UnixStream::connect(&listen).unwrap();
        let (server, _) = pipewire.accept().unwrap();

        // Client to PipeWire, with the write end of a pipe.
        let (mut read_end, write_end) = std::io::pipe().unwrap();
        send(&client, b"hello", &[OwnedFd::from(write_end)]).unwrap();
        let mut buffer = [0u8; 64];
        let (n, fds) = receive(&server, &mut buffer).unwrap();
        assert_eq!((&buffer[..n], fds.len()), (&b"hello"[..], 1));
        File::from(fds.into_iter().next().unwrap()).write_all(b"through the fd").unwrap();
        let mut got = [0u8; 14];
        read_end.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"through the fd");

        // PipeWire to client, bytes only.
        send(&server, b"back", &[]).unwrap();
        let (n, fds) = receive(&client, &mut buffer).unwrap();
        assert_eq!((&buffer[..n], fds.len()), (&b"back"[..], 0));

        // Closing one side closes the other.
        drop(server);
        assert_eq!(receive(&client, &mut buffer).unwrap().0, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
