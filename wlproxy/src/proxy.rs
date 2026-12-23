//! Filtering Wayland proxy for one qube, on the host side.
//!
//! Every message from the guest is decoded against the protocol tables before it
//! is forwarded. Anything unknown, malformed or not allowed closes that client.
//!
//! - Only the globals in `allowed` exist for the qube.
//! - Window titles start with `[qube]` and app_ids with `cells.qube.`, also for
//!   windows that never set them, so compositor rules can trust both.
//! - Copy and paste works between the programs of the qube, see `clipboard`. The
//!   compositor's own clipboard, and drag-and-drop, never cross the proxy.
mod clipboard;
mod seccomp;

use std::{
    collections::{HashMap, VecDeque},
    env, fs,
    io::{self, IoSlice, IoSliceMut},
    mem::MaybeUninit,
    os::{
        fd::{AsFd, OwnedFd},
        unix::{
            fs::PermissionsExt,
            net::{UnixListener, UnixStream},
        },
    },
    path::Path,
    process::exit,
    sync::Arc,
    thread,
};

use clipboard::{Clipboard, Note};

use rustix::{
    event::{poll, PollFd, PollFlags},
    net::{
        recvmsg, sendmsg, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
        SendAncillaryMessage, SendFlags,
    },
};
use wayland_backend::protocol::{ArgumentType, Interface, MessageDesc};
use wayland_client::{protocol::*, Proxy};
use wayland_protocols::{
    wp::{
        cursor_shape::v1::client::wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
        fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
        viewporter::client::wp_viewporter::WpViewporter,
    },
    xdg::{
        decoration::zv1::client::zxdg_decoration_manager_v1::ZxdgDecorationManagerV1,
        shell::client::xdg_wm_base::XdgWmBase,
    },
};

type Iface = &'static Interface;
type Result<T> = std::result::Result<T, String>;

const SERVER_IDS: u32 = 0xff00_0000;
const MAX_MESSAGE: usize = 4096;
const MAX_LABEL: usize = 512; // bytes of guest text in a title or app_id
const MAX_QUEUE: usize = 1 << 20;
const MAX_BATCH: usize = 64 * 1024;
const MAX_FDS: usize = 28; // libwayland's own per-message limit
const MAX_CLIENTS: usize = 128;
const MAX_OBJECTS: usize = 65536;

fn allowed(name: &str) -> Option<Iface> {
    let all: [Iface; 11] = [
        wl_compositor::WlCompositor::interface(),
        wl_subcompositor::WlSubcompositor::interface(),
        wl_shm::WlShm::interface(),
        wl_output::WlOutput::interface(),
        wl_seat::WlSeat::interface(),
        // Clients expect it to exist; see `drop_request` and `drop_event`.
        wl_data_device_manager::WlDataDeviceManager::interface(),
        XdgWmBase::interface(),
        WpViewporter::interface(),
        WpFractionalScaleManagerV1::interface(),
        WpCursorShapeManagerV1::interface(),
        ZxdgDecorationManagerV1::interface(),
    ];
    all.into_iter().find(|i| i.name == name)
}

/// Guest requests that would hand data or drags to other clients.
fn drop_request(iface: &str, message: &str) -> bool {
    matches!((iface, message), ("wl_data_device", "set_selection" | "start_drag"))
}

/// Compositor events that would show another client's data to the guest. The objects they create are
/// never shown either, so every server-side id the guest knows is one of ours.
fn drop_event(iface: &str) -> bool {
    matches!(iface, "wl_data_device" | "wl_data_offer")
}

fn u32_at(data: &[u8], at: usize) -> Result<u32> {
    let bytes = data.get(at..at + 4).ok_or("truncated message")?;
    Ok(u32::from_ne_bytes(bytes.try_into().unwrap()))
}

/// Length-prefixed bytes at `at`, and the offset after their padding.
fn array_at(data: &[u8], at: usize) -> Result<(&[u8], usize)> {
    let len = u32_at(data, at)? as usize;
    if len > MAX_MESSAGE {
        return Err("oversized argument".into());
    }
    let end = at + 4 + len.next_multiple_of(4);
    if end > data.len() {
        return Err("truncated argument".into());
    }
    Ok((&data[at + 4..at + 4 + len], end))
}

fn string_at(data: &[u8], at: usize) -> Result<(&str, usize)> {
    let (bytes, end) = array_at(data, at)?;
    let Some((0, text)) = bytes.split_last() else {
        return Err("unterminated string".into());
    };
    Ok((std::str::from_utf8(text).map_err(|_| "string is not UTF-8")?, end))
}

fn message(object: u32, opcode: u16, body: &[u8]) -> Vec<u8> {
    let size = (8 + body.len()) as u32;
    let mut out = Vec::with_capacity(size as usize);
    out.extend(object.to_ne_bytes());
    out.extend((size << 16 | opcode as u32).to_ne_bytes());
    out.extend(body);
    out
}

fn string_message(object: u32, opcode: u16, text: &str) -> Vec<u8> {
    let len = text.len() + 1;
    let mut body = (len as u32).to_ne_bytes().to_vec();
    body.extend(text.as_bytes());
    body.resize(4 + len.next_multiple_of(4), 0);
    message(object, opcode, &body)
}

/// Guest text made safe for a label: no control or direction-changing characters.
fn clean(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        let hidden = c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}');
        if out.len() + c.len_utf8() > MAX_LABEL {
            break;
        }
        if !hidden {
            out.push(c);
        }
    }
    out
}

fn title(qube: &str, text: &str) -> String {
    format!("[{qube}] {}", clean(text))
}

fn app_id(qube: &str, text: &str) -> String {
    format!("cells.{qube}.{}", clean(text))
}

struct Parsed {
    size: usize,
    fds: usize,
    /// Object created by this message.
    new: Option<(u32, Iface)>,
}

/// Walk the arguments of a message with a fixed signature.
fn parse(desc: &MessageDesc, data: &[u8]) -> Result<Parsed> {
    let mut parsed = Parsed { size: 8, fds: 0, new: None };
    for arg in desc.signature {
        parsed.size = match arg {
            ArgumentType::Fd => {
                parsed.fds += 1;
                parsed.size
            }
            ArgumentType::Str(_) | ArgumentType::Array => array_at(data, parsed.size)?.1,
            ArgumentType::NewId => {
                let iface = desc.child_interface.ok_or("untyped new object")?;
                parsed.new = Some((u32_at(data, parsed.size)?, iface));
                parsed.size + 4
            }
            _ => {
                u32_at(data, parsed.size)?;
                parsed.size + 4
            }
        };
    }
    Ok(parsed)
}

/// ocaml-wayland, used by the guest proxy, reserves a word for every argument, also for those that are
/// not a plain word: strings, arrays and file descriptors. Those words stay zero at the end of the message.
/// Cut them off, so only exact messages go on. `spare` is the number of such arguments.
fn trim(data: &[u8], size: usize, spare: usize) -> Result<Vec<u8>> {
    let slack = &data[size.min(data.len())..];
    if slack.len() > 4 * spare || slack.iter().any(|b| *b != 0) {
        return Err("wrong message size".into());
    }
    Ok(message(u32_at(data, 0)?, (u32_at(data, 4)? & 0xffff) as u16, &data[8..size]))
}

fn spare(desc: &MessageDesc) -> usize {
    desc.signature.iter().filter(|a| matches!(a, ArgumentType::Str(_) | ArgumentType::Array | ArgumentType::Fd)).count()
}

/// Protocol state of one client connection.
struct Session {
    qube: String,
    objects: HashMap<u32, Iface>,
    globals: HashMap<u32, Iface>,
    /// Data offers of the compositor, which the guest never learns about.
    hidden: HashMap<u32, Iface>,
    clipboard: Arc<Clipboard>,
    connection: u64,
    /// Types offered by each data source of this client.
    sources: HashMap<u32, Vec<String>>,
    /// Requests of our own to the compositor.
    to_host: Vec<Vec<u8>>,
    /// Callbacks of wl_display.sync that have not been deleted yet.
    syncs: Vec<u32>,
}

/// What to forward: complete messages, and how many of the queued fds go along.
struct Verdict {
    out: Vec<Vec<u8>>,
    fds: usize,
    forward_fds: bool,
    /// Give the file descriptor to the clipboard, which writes data of this type to it.
    paste: Option<String>,
    /// Deliver after everything else that arrived together with it.
    late: bool,
}

impl Session {
    fn new(qube: &str, clipboard: Arc<Clipboard>, connection: u64) -> Self {
        Session {
            hidden: HashMap::new(),
            clipboard,
            connection,
            sources: HashMap::new(),
            to_host: Vec::new(),
            syncs: Vec::new(),
            qube: qube.into(),
            objects: HashMap::from([(1, wl_display::WlDisplay::interface())]),
            globals: HashMap::new(),
        }
    }

    /// A new object of the guest. It may reuse an id only after delete_id.
    fn add(&mut self, id: u32, iface: Iface) -> Result<()> {
        if id == 0 || id >= SERVER_IDS {
            return Err(format!("object id {id} out of range"));
        }
        if self.objects.insert(id, iface).is_some() {
            return Err(format!("object id {id} already in use"));
        }
        if self.objects.len() > MAX_OBJECTS {
            return Err("too many objects".into());
        }
        Ok(())
    }

    fn request(&mut self, data: &[u8]) -> Result<Verdict> {
        let (id, opcode) = (u32_at(data, 0)?, (u32_at(data, 4)? & 0xffff) as u16);
        let iface = *self.objects.get(&id).ok_or(format!("unknown object {id}"))?;
        let desc = iface.requests.get(opcode as usize).ok_or(format!("{}: bad opcode", iface.name))?;

        if (iface.name, desc.name) == ("wl_registry", "bind") {
            // bind(name, interface, version, new_id)
            let global = *self.globals.get(&u32_at(data, 8)?).ok_or("bind to a hidden global")?;
            let (wanted, at) = string_at(data, 12)?;
            let version = u32_at(data, at)?;
            let new = u32_at(data, at + 4)?;
            if wanted != global.name || version == 0 || version > global.version {
                return Err("bad bind".into());
            }
            let exact = trim(data, at + 8, 1)?;
            self.add(new, global)?;
            return Ok(Verdict { out: vec![exact], fds: 0, forward_fds: true, paste: None, late: false });
        }

        let parsed = parse(desc, data)?;
        let exact = trim(data, parsed.size, spare(desc)).map_err(|e| format!("{}.{}: {e}", iface.name, desc.name))?;
        if let Some((new, child)) = parsed.new {
            self.add(new, child)?;
        }
        let mut out = Vec::new();
        let mut paste = None;
        if (iface.name, desc.name) == ("wl_display", "sync") {
            self.syncs.push(u32_at(data, 8)?);
        }
        self.clipboard_request(id, iface, desc.name, data)?;
        match (iface.name, desc.name) {
            // Our own object: the compositor does not know it.
            ("wl_data_offer", "receive") => paste = Some(string_at(data, 8)?.0.to_owned()),
            ("wl_data_offer", "destroy") => {
                self.objects.remove(&id);
            }
            ("wl_data_offer", _) => {}
            pair if drop_request(pair.0, pair.1) => {}
            ("xdg_toplevel", "set_title") => {
                out.push(string_message(id, opcode, &title(&self.qube, string_at(data, 8)?.0)));
            }
            ("xdg_toplevel", "set_app_id") => {
                out.push(string_message(id, opcode, &app_id(&self.qube, string_at(data, 8)?.0)));
            }
            ("xdg_surface", "get_toplevel") => {
                // Label the window before the guest can map it.
                let (new, child) = parsed.new.ok_or("get_toplevel without object")?;
                let op = |name| child.requests.iter().position(|r| r.name == name).unwrap() as u16;
                out.push(exact);
                out.push(string_message(new, op("set_title"), &title(&self.qube, "")));
                out.push(string_message(new, op("set_app_id"), &app_id(&self.qube, "")));
            }
            _ => out.push(exact),
        }
        Ok(Verdict { forward_fds: !out.is_empty(), out, fds: parsed.fds, paste, late: false })
    }

    fn clipboard_request(&mut self, id: u32, iface: Iface, name: &str, data: &[u8]) -> Result<()> {
        match (iface.name, name) {
            ("wl_data_source", "offer") => {
                let mime = string_at(data, 8)?.0;
                let types = self.sources.entry(id).or_default();
                if types.len() == 64 || mime.len() > 256 {
                    return Err("too many or too long data types".into());
                }
                types.push(mime.into());
            }
            ("wl_data_source", "destroy") => {
                self.sources.remove(&id);
                self.clipboard.clear(self.connection, Some(id));
            }
            ("wl_data_device", "set_selection") => match u32_at(data, 8)? {
                0 => self.clipboard.clear(self.connection, None),
                source => {
                    if self.objects.get(&source).is_none_or(|i| i.name != "wl_data_source") {
                        return Err("the selection is not a data source".into());
                    }
                    self.clipboard.copy(self.connection, source, self.sources.get(&source).cloned().unwrap_or_default());
                }
            },
            _ => {}
        }
        Ok(())
    }

    /// Events of our own for the guest.
    fn note(&mut self, note: Note) -> Vec<(Vec<u8>, Vec<OwnedFd>)> {
        let event = |iface: Iface, name| iface.events.iter().position(|e| e.name == name).unwrap() as u16;
        let source_iface = wl_data_source::WlDataSource::interface();
        match note {
            Note::Send { source, mime, to } if self.sources.contains_key(&source) => {
                vec![(string_message(source, event(source_iface, "send"), &mime), vec![to])]
            }
            Note::Cancelled { source } if self.sources.contains_key(&source) => {
                vec![(message(source, event(source_iface, "cancelled"), &[]), vec![])]
            }
            Note::Send { .. } | Note::Cancelled { .. } => vec![],
            Note::Selection if self.objects.len() > MAX_OBJECTS => vec![], // it never destroys an offer
            Note::Selection => {
                let (device_iface, offer_iface) = (wl_data_device::WlDataDevice::interface(), wl_data_offer::WlDataOffer::interface());
                let devices: Vec<u32> = self.objects.iter().filter(|(_, i)| i.name == "wl_data_device").map(|(id, _)| *id).collect();
                let mimes = self.clipboard.mimes();
                let mut out = Vec::new();
                for device in devices {
                    let mut offer = 0;
                    if !mimes.is_empty() {
                        // Clients expect the lowest free id, as libwayland would choose.
                        offer = (SERVER_IDS..).find(|id| !self.objects.contains_key(id)).unwrap();
                        self.objects.insert(offer, offer_iface);
                        out.push(message(device, event(device_iface, "data_offer"), &offer.to_ne_bytes()));
                        out.extend(mimes.iter().map(|m| string_message(offer, event(offer_iface, "offer"), m)));
                    }
                    out.push(message(device, event(device_iface, "selection"), &offer.to_ne_bytes()));
                }
                out.into_iter().map(|m| (m, vec![])).collect()
            }
        }
    }

    fn event(&mut self, data: &[u8]) -> Result<Verdict> {
        let (id, opcode) = (u32_at(data, 0)?, (u32_at(data, 4)? & 0xffff) as usize);
        let known = if id < SERVER_IDS { &self.objects } else { &self.hidden };
        let iface = *known.get(&id).ok_or(format!("event for unknown object {id}"))?;
        let desc = iface.events.get(opcode).ok_or(format!("{}: bad event", iface.name))?;
        let parsed = parse(desc, data)?;
        if parsed.size != data.len() {
            return Err(format!("{}.{}: wrong message size", iface.name, desc.name));
        }
        if let Some((new, child)) = parsed.new {
            if new < SERVER_IDS || !drop_event(child.name) || self.hidden.len() > MAX_OBJECTS {
                return Err(format!("{}: unexpected new object", desc.name));
            }
            self.hidden.insert(new, child);
            // Nobody will use it. Without this the compositor would keep one per clipboard change.
            let destroy = child.requests.iter().position(|r| r.name == "destroy").unwrap() as u16;
            self.to_host.push(message(new, destroy, &[]));
        }
        let mut out = vec![data.to_vec()];
        // Compositors answer a sync at once but send window configurations at the end of the same round.
        // Clients such as wl-copy take the answer to mean that the configuration has arrived. That holds when
        // they read both together, but the guest proxy delivers messages one by one. So the answer goes last.
        let mut late = desc.name == "done" && self.syncs.contains(&id);
        match (iface.name, desc.name) {
            ("wl_display", "delete_id") => {
                let gone = u32_at(data, 8)?;
                self.objects.remove(&gone);
                if let Some(at) = self.syncs.iter().position(|s| *s == gone) {
                    self.syncs.swap_remove(at);
                    late = true;
                }
            }
            ("wl_keyboard", "enter") => self.clipboard.focus(self.connection, true),
            ("wl_keyboard", "leave") => self.clipboard.focus(self.connection, false),
            ("wl_registry", "global") => {
                let name = u32_at(data, 8)?;
                let (interface, at) = string_at(data, 12)?;
                match allowed(interface) {
                    Some(known) => {
                        // Never offer a version newer than the tables we decode with.
                        let version = u32_at(data, at)?.min(known.version);
                        self.globals.insert(name, known);
                        let end = out[0].len();
                        out[0][end - 4..].copy_from_slice(&version.to_ne_bytes());
                    }
                    None => out.clear(),
                }
            }
            ("wl_registry", "global_remove") => {
                // Keep the entry: the guest may still bind it until it sees this.
                if !self.globals.contains_key(&u32_at(data, 8)?) {
                    out.clear();
                }
            }
            (name, _) if drop_event(name) => out.clear(),
            _ => {}
        }
        Ok(Verdict { forward_fds: !out.is_empty(), out, fds: parsed.fds, paste: None, late })
    }
}

/// One direction of a connection: bytes and fds read but not yet forwarded.
#[derive(Default)]
struct Pipe {
    input: Vec<u8>,
    in_fds: VecDeque<OwnedFd>,
    output: VecDeque<(Vec<u8>, Vec<OwnedFd>)>,
    queued: usize,
}

impl Pipe {
    /// False at end of stream.
    fn read(&mut self, from: &UnixStream) -> Result<bool> {
        let mut buffer = [0u8; 16384];
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_FDS))];
        let mut control = RecvAncillaryBuffer::new(&mut space);
        let flags = RecvFlags::DONTWAIT | RecvFlags::CMSG_CLOEXEC;
        let received = match recvmsg(from, &mut [IoSliceMut::new(&mut buffer)], &mut control, flags) {
            Ok(r) => r,
            Err(rustix::io::Errno::AGAIN | rustix::io::Errno::INTR) => return Ok(true),
            Err(e) => return Err(e.to_string()),
        };
        for item in control.drain() {
            if let RecvAncillaryMessage::ScmRights(fds) = item {
                self.in_fds.extend(fds);
            }
        }
        if received.flags.contains(rustix::net::ReturnFlags::CTRUNC) || self.in_fds.len() > 4 * MAX_FDS {
            return Err("too many file descriptors".into());
        }
        self.input.extend(&buffer[..received.bytes]);
        Ok(received.bytes > 0)
    }

    fn push(&mut self, bytes: Vec<u8>, fds: Vec<OwnedFd>) {
        self.queued += bytes.len();
        self.output.push_back((bytes, fds));
    }

    fn filter(&mut self, clipboard: &Clipboard, mut judge: impl FnMut(&[u8]) -> Result<Verdict>) -> Result<()> {
        let mut at = 0;
        let mut late = Vec::new();
        while self.input.len() - at >= 8 {
            let size = (u32_at(&self.input, at + 4)? >> 16) as usize;
            if size < 8 || !size.is_multiple_of(4) || size > MAX_MESSAGE {
                return Err("bad message size".into());
            }
            if self.input.len() - at < size {
                break;
            }
            let verdict = judge(&self.input[at..at + size])?;
            if verdict.fds > self.in_fds.len() {
                return Err("missing file descriptor".into());
            }
            let mut fds: Vec<OwnedFd> = self.in_fds.drain(..verdict.fds).collect();
            if let Some(mime) = verdict.paste {
                clipboard.paste(mime, fds.pop().ok_or("missing file descriptor")?);
            }
            if !verdict.forward_fds {
                fds.clear();
            }
            for bytes in verdict.out {
                if verdict.late {
                    late.push(bytes);
                } else {
                    self.push(bytes, std::mem::take(&mut fds));
                }
            }
            at += size;
        }
        for bytes in late {
            self.push(bytes, vec![]);
        }
        self.input.drain(..at);
        Ok(())
    }

    /// Everything that is queued goes out together, as it came in. Some clients rely on replies that
    /// the compositor sent in one go also arriving in one read.
    fn write(&mut self, to: &UnixStream) -> Result<()> {
        while !self.output.is_empty() {
            let (mut bytes, mut fds) = (Vec::new(), Vec::new());
            while let Some((next, next_fds)) = self.output.front() {
                if !bytes.is_empty() && (bytes.len() + next.len() > MAX_BATCH || fds.len() + next_fds.len() > MAX_FDS) {
                    break;
                }
                let (next, next_fds) = self.output.pop_front().unwrap();
                bytes.extend(next);
                fds.extend(next_fds);
            }
            let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_FDS))];
            let mut control = SendAncillaryBuffer::new(&mut space);
            let borrowed: Vec<_> = fds.iter().map(|f| f.as_fd()).collect();
            if !borrowed.is_empty() && !control.push(SendAncillaryMessage::ScmRights(&borrowed)) {
                return Err("too many file descriptors".into());
            }
            match sendmsg(to, &[IoSlice::new(&bytes)], &mut control, SendFlags::DONTWAIT | SendFlags::NOSIGNAL) {
                Ok(sent) => {
                    self.queued -= sent;
                    if sent < bytes.len() {
                        // The file descriptors went with the first byte.
                        self.output.push_front((bytes.split_off(sent), vec![]));
                    }
                }
                Err(rustix::io::Errno::AGAIN) => {
                    self.output.push_front((bytes, fds));
                    return Ok(());
                }
                Err(rustix::io::Errno::INTR) => self.output.push_front((bytes, fds)),
                Err(e) => return Err(e.to_string()),
            }
        }
        Ok(())
    }
}

fn serve(guest: UnixStream, host: UnixStream, qube: &str, clipboard: &Arc<Clipboard>) -> Result<()> {
    let (connection, inbox) = clipboard.join().map_err(|e| e.to_string())?;
    let result = relay(guest, host, Session::new(qube, clipboard.clone(), connection), &inbox);
    clipboard.leave(connection);
    result
}

fn relay(guest: UnixStream, host: UnixStream, mut session: Session, inbox: &clipboard::Inbox) -> Result<()> {
    let clipboard = session.clipboard.clone();
    let wake = inbox.wake();
    let (mut up, mut down) = (Pipe::default(), Pipe::default());
    loop {
        // Stop reading a side while the other one is not draining.
        let want = |reads: &Pipe, writes: &Pipe| {
            let mut flags = PollFlags::empty();
            flags.set(PollFlags::IN, reads.queued < MAX_QUEUE);
            flags.set(PollFlags::OUT, !writes.output.is_empty());
            flags
        };
        let mut fds = [PollFd::new(&guest, want(&up, &down)), PollFd::new(&host, want(&down, &up)), PollFd::new(&wake, PollFlags::IN)];
        match poll(&mut fds, None) {
            Ok(_) => {}
            Err(rustix::io::Errno::INTR) => continue,
            Err(e) => return Err(e.to_string()),
        }
        let ready = PollFlags::IN | PollFlags::HUP | PollFlags::ERR;
        let (from_guest, from_host) = (fds[0].revents().intersects(ready), fds[1].revents().intersects(ready));
        let mut open = true;
        if from_guest {
            open &= up.read(&guest)?;
            up.filter(&clipboard, |m| session.request(m))?;
        }
        if from_host {
            open &= down.read(&host)?;
            down.filter(&clipboard, |m| session.event(m))?;
            for bytes in session.to_host.drain(..) {
                up.push(bytes, vec![]);
            }
        }
        for note in inbox.take() {
            for (bytes, fds) in session.note(note) {
                down.push(bytes, fds);
            }
        }
        up.write(&host)?;
        down.write(&guest)?;
        if !open {
            return Ok(());
        }
    }
}

/// After setup this process only accepts on its sockets and connects to the compositor's: no file access at all,
/// and no way to gain privileges. Connecting to a socket path is not a file access to Landlock, so that still works.
/// Then a system-call allowlist (seccomp.rs).
fn confine() {
    use landlock::{Access, AccessFs, Ruleset, RulesetAttr, RulesetStatus, ABI};
    let _ = rustix::thread::set_no_new_privs(true);
    let status = Ruleset::default()
        .handle_access(AccessFs::from_all(ABI::V3))
        .and_then(|r| r.create())
        .and_then(|r| r.restrict_self());
    match status {
        Ok(s) if s.ruleset == RulesetStatus::FullyEnforced => {}
        Ok(_) => eprintln!("cells-wlproxy: Landlock is only partly available; running with what there is"),
        Err(e) => eprintln!("cells-wlproxy: Landlock unavailable ({e}); running without it"),
    }
    // Unlike Landlock, seccomp is always there on the host: if it cannot be installed, something is wrong. Fail closed.
    if let Err(e) = seccomp::install() {
        eprintln!("cells-wlproxy: {e}");
        exit(1);
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 31 && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn main() -> io::Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    let [listen, upstream, qube, control] = args.as_slice() else {
        eprintln!("usage: cells-wlproxy LISTEN_SOCKET COMPOSITOR_SOCKET QUBE CLIPBOARD_SOCKET");
        exit(2);
    };
    if !valid_name(qube) {
        eprintln!("cells-wlproxy: bad qube name");
        exit(2);
    }
    let _ = fs::remove_file(listen);
    let listener = UnixListener::bind(listen)?;
    // crosvm runs as another user, in the group of the socket's directory.
    fs::set_permissions(listen, fs::Permissions::from_mode(0o660))?;
    let clipboard = Arc::new(Clipboard::default());
    clipboard::control(Path::new(control), clipboard.clone())?;
    confine();
    let clients = Arc::new(());
    for guest in listener.incoming() {
        let guest = guest?;
        if Arc::strong_count(&clients) > MAX_CLIENTS {
            eprintln!("cells-wlproxy[{qube}]: too many clients");
            continue;
        }
        let host = UnixStream::connect(upstream)?;
        let (qube, slot, clipboard) = (qube.clone(), clients.clone(), clipboard.clone());
        thread::spawn(move || {
            let _slot = slot;
            if let Err(e) = serve(guest, host, &qube, &clipboard) {
                eprintln!("cells-wlproxy[{qube}]: client closed: {}", clean(&e));
            }
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn op(iface: Iface, name: &str) -> u16 {
        iface.requests.iter().position(|r| r.name == name).unwrap() as u16
    }
    fn ev(iface: Iface, name: &str) -> u16 {
        iface.events.iter().position(|r| r.name == name).unwrap() as u16
    }
    fn words(list: &[u32]) -> Vec<u8> {
        list.iter().flat_map(|w| w.to_ne_bytes()).collect()
    }
    fn text(s: &str) -> Vec<u8> {
        string_message(0, 0, s)[8..].to_vec()
    }
    fn global(name: u32, interface: &str, version: u32) -> Vec<u8> {
        let body = [words(&[name]), text(interface), words(&[version])].concat();
        message(2, ev(wl_registry::WlRegistry::interface(), "global"), &body)
    }
    fn bind(name: u32, interface: &str, version: u32, id: u32) -> Vec<u8> {
        message(2, 0, &[words(&[name]), text(interface), words(&[version, id])].concat())
    }
    fn session() -> Session {
        let mut s = Session::new("work", Arc::default(), 1);
        let display = wl_display::WlDisplay::interface();
        s.request(&message(1, op(display, "get_registry"), &words(&[2]))).unwrap();
        s
    }
    /// A session with an xdg_toplevel as object 6; returns what get_toplevel sent.
    fn toplevel() -> (Session, Vec<Vec<u8>>) {
        let mut s = session();
        s.event(&global(1, "wl_compositor", 4)).unwrap();
        s.event(&global(2, "xdg_wm_base", 3)).unwrap();
        s.request(&bind(1, "wl_compositor", 4, 3)).unwrap();
        s.request(&bind(2, "xdg_wm_base", 3, 4)).unwrap();
        s.request(&message(3, op(s.objects[&3], "create_surface"), &words(&[5]))).unwrap();
        s.request(&message(4, op(s.objects[&4], "get_xdg_surface"), &words(&[7, 5]))).unwrap();
        let out = s.request(&message(7, op(s.objects[&7], "get_toplevel"), &words(&[6]))).unwrap().out;
        (s, out)
    }

    #[test]
    fn hides_and_refuses_other_globals() {
        let mut s = session();
        for name in ["zwlr_screencopy_manager_v1", "zwp_linux_dmabuf_v1", "xdg_activation_v1", "wl_callback"] {
            assert!(s.event(&global(9, name, 1)).unwrap().out.is_empty(), "{name}");
            assert!(s.request(&bind(9, name, 1, 3)).is_err(), "{name}");
        }
    }

    #[test]
    fn bind_must_match_the_advertised_global() {
        let mut s = session();
        s.event(&global(1, "wl_shm", 1)).unwrap();
        assert!(s.request(&bind(1, "zwlr_screencopy_manager_v1", 1, 3)).is_err());
        assert!(s.request(&bind(1, "wl_shm", 99, 3)).is_err());
        assert!(s.request(&bind(1, "wl_shm", 1, 3)).is_ok());
        assert!(s.request(&bind(1, "wl_shm", 1, 3)).is_err(), "id reuse");
    }

    #[test]
    fn caps_global_versions() {
        let out = session().event(&global(1, "wl_compositor", 9999)).unwrap().out;
        let version = u32_at(&out[0], out[0].len() - 4).unwrap();
        assert_eq!(version, wl_compositor::WlCompositor::interface().version);
    }

    #[test]
    fn labels_windows_that_never_set_a_title() {
        let (_, out) = toplevel();
        assert_eq!(out.len(), 3);
        assert_eq!(string_at(&out[1], 8).unwrap().0, "[work] ");
        assert_eq!(string_at(&out[2], 8).unwrap().0, "cells.work.");
    }

    #[test]
    fn labels_cannot_be_faked() {
        let (mut s, _) = toplevel();
        let iface = s.objects[&6];
        let fake = "[personal] bank\n\u{202e}x";
        let out = s.request(&string_message(6, op(iface, "set_title"), fake)).unwrap().out;
        assert_eq!(string_at(&out[0], 8).unwrap().0, "[work] [personal] bankx");
        let out = s.request(&string_message(6, op(iface, "set_app_id"), "cells.personal.x")).unwrap().out;
        assert_eq!(string_at(&out[0], 8).unwrap().0, "cells.work.cells.personal.x");
        let out = s.request(&string_message(6, op(iface, "set_title"), &"é".repeat(1500))).unwrap().out;
        assert!(out[0].len() < 600);
    }

    #[test]
    fn clipboard_does_not_cross() {
        let mut s = session();
        s.event(&global(1, "wl_data_device_manager", 3)).unwrap();
        s.event(&global(2, "wl_seat", 5)).unwrap();
        s.request(&bind(1, "wl_data_device_manager", 3, 3)).unwrap();
        s.request(&bind(2, "wl_seat", 5, 4)).unwrap();
        s.request(&message(3, op(s.objects[&3], "get_data_device"), &words(&[5, 4]))).unwrap();
        let device = s.objects[&5];
        assert!(s.request(&message(5, op(device, "set_selection"), &words(&[0, 1]))).unwrap().out.is_empty());
        let offer = SERVER_IDS + 1;
        assert!(s.event(&message(5, ev(device, "data_offer"), &words(&[offer]))).unwrap().out.is_empty());
        assert!(!s.objects.contains_key(&offer), "the guest must not be able to name it");
        assert_eq!(s.to_host.len(), 1, "and the compositor may forget it");
        let mime = string_message(offer, ev(s.hidden[&offer], "offer"), "text/plain");
        assert!(s.event(&mime).unwrap().out.is_empty());
        assert!(s.event(&message(5, ev(device, "selection"), &words(&[offer]))).unwrap().out.is_empty());
    }

    #[test]
    fn rejects_malformed_messages() {
        let mut s = session();
        assert!(s.request(&message(99, 0, &[])).is_err(), "unknown object");
        assert!(s.request(&message(1, 77, &[])).is_err(), "bad opcode");
        assert!(s.request(&message(1, 0, &[])).is_err(), "missing argument");
        assert!(s.request(&message(1, 0, &words(&[3, 4]))).is_err(), "extra argument");
        assert!(s.request(&message(1, 0, &words(&[3, 0, 0]))).is_err(), "too much slack");
        assert!(s.request(&message(1, 0, &words(&[SERVER_IDS]))).is_err(), "server id");
        let (mut s, _) = toplevel();
        let huge = message(6, op(s.objects[&6], "set_title"), &words(&[u32::MAX, 0]));
        assert!(s.request(&huge).is_err(), "huge string");
        let mut pipe = Pipe { input: words(&[1, 4 << 16]), ..Default::default() };
        assert!(pipe.filter(&Clipboard::default(), |_| unreachable!()).is_err(), "size below header");
    }

    #[test]
    fn spare_words_of_the_guest_proxy_are_removed() {
        let (mut s, _) = toplevel();
        let set_title = op(s.objects[&6], "set_title");
        let title = |zeros: usize| [string_message(6, set_title, "x")[8..].to_vec(), vec![0; zeros]].concat();
        let exact = s.request(&message(6, set_title, &title(0))).unwrap().out;
        assert_eq!(s.request(&message(6, set_title, &title(4))).unwrap().out, exact);
        assert!(s.request(&message(6, set_title, &title(8))).is_err(), "more than one per argument");
        let sync = op(wl_display::WlDisplay::interface(), "sync");
        assert!(s.request(&message(1, sync, &words(&[20, 0]))).is_err(), "no such argument");
    }

    #[test]
    fn file_descriptors_follow_their_message() {
        let mut s = session();
        s.event(&global(1, "wl_shm", 1)).unwrap();
        s.request(&bind(1, "wl_shm", 1, 3)).unwrap();
        let create = message(3, op(s.objects[&3], "create_pool"), &words(&[4, 4096]));
        let mut pipe = Pipe { input: create.clone(), ..Default::default() };
        assert!(pipe.filter(&Clipboard::default(), |m| s.request(m)).is_err(), "fd missing");
        s.objects.remove(&4);
        let mut pipe = Pipe { input: create, ..Default::default() };
        pipe.in_fds.push_back(fs::File::open("/dev/null").unwrap().into());
        pipe.filter(&Clipboard::default(), |m| s.request(m)).unwrap();
        assert_eq!(pipe.output[0].1.len(), 1);
        assert!(pipe.in_fds.is_empty());
    }

    #[test]
    fn the_answer_to_a_sync_comes_last() {
        let mut s = session();
        let display = wl_display::WlDisplay::interface();
        s.request(&message(1, op(display, "sync"), &words(&[3]))).unwrap();
        let done = message(3, 0, &words(&[7]));
        let deleted = message(1, ev(display, "delete_id"), &words(&[3]));
        let other = global(1, "wl_shm", 1);
        let mut pipe = Pipe { input: [done.clone(), deleted.clone(), other.clone()].concat(), ..Default::default() };
        pipe.filter(&Clipboard::default(), |m| s.event(m)).unwrap();
        let order: Vec<_> = pipe.output.iter().map(|(bytes, _)| bytes.clone()).collect();
        assert_eq!(order, [other, done, deleted]);
        assert!(s.syncs.is_empty());
    }

    #[test]
    fn messages_leave_in_one_batch_with_their_descriptors() {
        let (near, far) = UnixStream::pair().unwrap();
        let mut out = Pipe::default();
        for n in 0..40u32 {
            // More descriptors than fit in one go.
            out.push(words(&[n]), vec![fs::File::open("/dev/null").unwrap().into()]);
        }
        out.write(&near).unwrap();
        assert_eq!((out.queued, out.output.len()), (0, 0));
        let mut back = Pipe::default();
        back.read(&far).unwrap();
        assert_eq!((back.input.len(), back.in_fds.len()), (28 * 4, 28));
        back.read(&far).unwrap();
        assert_eq!((back.input.clone(), back.in_fds.len()), (words(&(0..40).collect::<Vec<_>>()), 40));
    }

    #[test]
    fn qube_names() {
        assert!(valid_name("sys-net"));
        for bad in ["", "a b", "../x", "Work", "a]"] {
            assert!(!valid_name(bad), "{bad}");
        }
    }
}
