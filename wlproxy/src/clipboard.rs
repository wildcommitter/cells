//! The clipboard of one qube. Its programs share it among themselves; the compositor never hears of it.
//! The host can take the text out (secure copy) or put text in (secure paste), and nothing else can.
use std::{
    collections::HashMap,
    fs::File,
    io::{self, Read, Write},
    os::{
        fd::{AsFd, OwnedFd},
        unix::net::UnixListener,
    },
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
    thread,
    time::{Duration, Instant},
};

use rustix::{
    event::{eventfd, poll, EventfdFlags, PollFd, PollFlags},
    pipe::{pipe_with, PipeFlags},
};

/// Largest text that crosses between qubes.
pub const MAX_TEXT: usize = 1 << 20;
const PATIENCE: Duration = Duration::from_secs(2);
const TEXT_TYPES: [&str; 5] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain", "TEXT", "STRING"];

/// Something a connection has to tell its client.
pub enum Note {
    /// The clipboard changed, or the client got the keyboard: offer what is there now.
    Selection,
    /// Another program pastes: write the data of this source to the file descriptor.
    Send { source: u32, mime: String, to: OwnedFd },
    /// Somebody else copied.
    Cancelled { source: u32 },
}

/// Notes for one connection, from other threads.
pub struct Inbox {
    notes: Mutex<Vec<Note>>,
    wake: OwnedFd,
}

impl Inbox {
    fn push(&self, note: Note) {
        lock(&self.notes).push(note);
        let _ = rustix::io::write(&self.wake, &1u64.to_ne_bytes());
    }
    pub fn take(&self) -> Vec<Note> {
        let _ = rustix::io::read(&self.wake, &mut [0; 8]);
        std::mem::take(&mut lock(&self.notes))
    }
    pub fn wake(&self) -> impl AsFd + '_ {
        self.wake.as_fd()
    }
}

#[derive(Clone)]
enum Content {
    Guest { connection: u64, source: u32, mimes: Vec<String> },
    Host(Arc<[u8]>),
}

#[derive(Default)]
struct State {
    next: u64,
    inboxes: HashMap<u64, Arc<Inbox>>,
    content: Option<Content>,
    focus: Option<u64>,
}

#[derive(Default)]
pub struct Clipboard(Mutex<State>);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl State {
    fn tell(&self, connection: u64, note: Note) {
        if let Some(inbox) = self.inboxes.get(&connection) {
            inbox.push(note);
        }
    }
    fn replace(&mut self, content: Option<Content>) {
        if let Some(Content::Guest { connection, source, .. }) = std::mem::replace(&mut self.content, content) {
            self.tell(connection, Note::Cancelled { source });
        }
        if let Some(focus) = self.focus {
            self.tell(focus, Note::Selection);
        }
    }
}

impl Clipboard {
    pub fn join(&self) -> io::Result<(u64, Arc<Inbox>)> {
        let wake = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?;
        let inbox = Arc::new(Inbox { notes: Mutex::default(), wake });
        let mut state = lock(&self.0);
        state.next += 1;
        let id = state.next;
        state.inboxes.insert(id, inbox.clone());
        Ok((id, inbox))
    }

    pub fn leave(&self, connection: u64) {
        let mut state = lock(&self.0);
        state.inboxes.remove(&connection);
        if state.focus == Some(connection) {
            state.focus = None;
        }
        if matches!(state.content, Some(Content::Guest { connection: c, .. }) if c == connection) {
            state.replace(None);
        }
    }

    pub fn focus(&self, connection: u64, on: bool) {
        let mut state = lock(&self.0);
        if on {
            state.focus = Some(connection);
            state.tell(connection, Note::Selection);
        } else if state.focus == Some(connection) {
            state.focus = None;
        }
    }

    pub fn copy(&self, connection: u64, source: u32, mimes: Vec<String>) {
        lock(&self.0).replace(Some(Content::Guest { connection, source, mimes }));
    }

    /// The program cleared the clipboard, or destroyed the source that was in it.
    pub fn clear(&self, connection: u64, only: Option<u32>) {
        let mut state = lock(&self.0);
        let ours = matches!(state.content, Some(Content::Guest { connection: c, source, .. }) if c == connection && only.is_none_or(|s| s == source));
        if ours {
            state.content = None; // no Cancelled: the program did this itself
            state.replace(None);
        }
    }

    /// Types on offer; empty when the clipboard is.
    pub fn mimes(&self) -> Vec<String> {
        match &lock(&self.0).content {
            None => Vec::new(),
            Some(Content::Guest { mimes, .. }) => mimes.clone(),
            Some(Content::Host(_)) => TEXT_TYPES.map(String::from).into(),
        }
    }

    /// A program pastes.
    pub fn paste(&self, mime: String, to: OwnedFd) {
        let state = lock(&self.0);
        match &state.content {
            Some(Content::Guest { connection, source, mimes }) if mimes.contains(&mime) => {
                state.tell(*connection, Note::Send { source: *source, mime, to });
            }
            Some(Content::Host(text)) if TEXT_TYPES.contains(&mime.as_str()) => {
                let text = text.clone();
                // The program decides when it reads, so not on a thread that has other work.
                thread::spawn(move || write_with_patience(to, &text));
            }
            _ => {} // dropping the descriptor tells the program that there is nothing
        }
    }

    /// Secure copy. None if there is no text.
    pub fn take_text(&self) -> io::Result<Option<Vec<u8>>> {
        let from = {
            let state = lock(&self.0);
            match &state.content {
                None => return Ok(None),
                Some(Content::Host(text)) => return Ok(Some(text.to_vec())),
                Some(Content::Guest { connection, source, mimes }) => {
                    let Some(mime) = TEXT_TYPES.iter().find(|t| mimes.iter().any(|m| m == *t)) else { return Ok(None) };
                    let (from, to) = pipe_with(PipeFlags::CLOEXEC)?;
                    state.tell(*connection, Note::Send { source: *source, mime: (*mime).into(), to });
                    from
                }
            }
        };
        read_with_patience(from).map(Some)
    }

    /// Secure paste.
    pub fn put_text(&self, text: Vec<u8>) {
        lock(&self.0).replace(Some(Content::Host(text.into())));
    }
}

fn ready(fd: &impl AsFd, what: PollFlags, deadline: Instant) -> io::Result<()> {
    let left = deadline.saturating_duration_since(Instant::now());
    let time = left.try_into().map_err(io::Error::other)?;
    match poll(&mut [PollFd::new(fd, what)], Some(&time))? {
        0 => Err(io::ErrorKind::TimedOut.into()),
        _ => Ok(()),
    }
}

fn read_with_patience(from: OwnedFd) -> io::Result<Vec<u8>> {
    let (mut from, deadline) = (File::from(from), Instant::now() + PATIENCE);
    let (mut text, mut buffer) = (Vec::new(), [0; 4096]);
    loop {
        ready(&from, PollFlags::IN, deadline)?;
        match from.read(&mut buffer)? {
            0 => return Ok(text),
            n if text.len() + n > MAX_TEXT => return Err(io::Error::other("the text is too long")),
            n => text.extend(&buffer[..n]),
        }
    }
}

fn write_with_patience(to: OwnedFd, mut text: &[u8]) {
    // fcntl, not ioctl(FIONBIO): the seccomp filter allows no ioctl at all.
    {
        use std::os::fd::AsRawFd;
        let fd = to.as_raw_fd();
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFL);
            if flags >= 0 {
                libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
            }
        }
    }
    let (mut to, deadline) = (File::from(to), Instant::now() + PATIENCE);
    while !text.is_empty() && ready(&to, PollFlags::OUT, deadline).is_ok() {
        match to.write(text) {
            Ok(n) => text = &text[n..],
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(_) => return,
        }
    }
}

/// For `cellctl copy` and `cellctl paste`: `g` answers with the text, `p` and then text stores it.
/// The socket is in the user's private runtime directory; no qube can reach it.
pub fn control(path: &Path, clipboard: Arc<Clipboard>) -> io::Result<()> {
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path)?;
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let _ = (stream.set_read_timeout(Some(PATIENCE)), stream.set_write_timeout(Some(PATIENCE)));
            let mut verb = [0];
            let result = stream.read_exact(&mut verb).and_then(|()| match &verb {
                b"g" => stream.write_all(&clipboard.take_text()?.unwrap_or_default()),
                b"p" => {
                    let mut text = Vec::new();
                    (&mut stream).take(MAX_TEXT as u64 + 1).read_to_end(&mut text)?;
                    if text.len() > MAX_TEXT {
                        return Err(io::Error::other("the text is too long"));
                    }
                    clipboard.put_text(text);
                    stream.write_all(b"ok\n")
                }
                _ => Ok(()),
            });
            if let Err(e) = result {
                eprintln!("clipboard: {e}");
            }
        }
    });
    Ok(())
}
