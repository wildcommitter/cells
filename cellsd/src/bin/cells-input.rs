//! The host side of the USB input proxy (cells::input): records from sys-usb's agent, passed on by cellsd, become
//! virtual devices made with /dev/uinput, which the desktop uses like any other keyboard or mouse. Runs as user
//! cells-input under cells-input.service, which systemd starts for cellsd's connection (cells-input.socket). Every
//! record is checked: a device sends only what its kind allows, at a limited rate, and a new one is used only once
//! cellsd says yes (input.conf, or the owner's answer to a prompt).
use std::{
    collections::HashMap,
    fs::{File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            fs::OpenOptionsExt,
            net::{UnixListener, UnixStream},
        },
    },
    process::exit,
    time::{Duration, Instant},
};

use cells::input::{allowed, Kind, Record, ABSES, ABS_MAX, ADD, BUTTONS, EVENT, EV_ABS, EV_KEY, EV_REL, EV_SYN, KEYS, RECORD, RELS, REMOVE};

const ASK: &str = "/run/cells/input-ask.sock";
/// More than this many events a second from one device are dropped: no person types or moves that fast.
const RATE: u32 = 2000;

// <linux/uinput.h>
const UI_DEV_CREATE: u64 = 0x5501;
const UI_DEV_DESTROY: u64 = 0x5502;
const fn iow(nr: u64, size: u64) -> u64 {
    (1 << 30) | (size << 16) | (0x55 << 8) | nr
}
const UI_DEV_SETUP: u64 = iow(3, 92);
const UI_ABS_SETUP: u64 = iow(4, 28);
const UI_SET_EVBIT: u64 = iow(100, 4);
const UI_SET_KEYBIT: u64 = iow(101, 4);
const UI_SET_RELBIT: u64 = iow(102, 4);
const UI_SET_ABSBIT: u64 = iow(103, 4);

struct Virtual(File);

impl Virtual {
    fn ioctl(&self, request: u64, arg: usize) -> io::Result<()> {
        if unsafe { libc::ioctl(self.0.as_raw_fd(), request as _, arg) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// A device that can send exactly what `kind` allows (cells::input::allowed).
    fn new(kind: Kind, id: u8) -> io::Result<Virtual> {
        let file = OpenOptions::new().write(true).custom_flags(libc::O_NONBLOCK).open("/dev/uinput")?;
        let v = Virtual(file);
        let set = |request: u64, codes: &mut dyn Iterator<Item = u16>| -> io::Result<()> {
            for c in codes {
                v.ioctl(request, c as usize)?;
            }
            Ok(())
        };
        match kind {
            Kind::Keyboard => {
                v.ioctl(UI_SET_EVBIT, EV_KEY as usize)?;
                set(UI_SET_KEYBIT, &mut KEYS.clone())?;
            }
            Kind::Mouse => {
                v.ioctl(UI_SET_EVBIT, EV_KEY as usize)?;
                set(UI_SET_KEYBIT, &mut BUTTONS.clone())?;
                v.ioctl(UI_SET_EVBIT, EV_REL as usize)?;
                set(UI_SET_RELBIT, &mut RELS.iter().copied())?;
            }
            Kind::Tablet => {
                v.ioctl(UI_SET_EVBIT, EV_KEY as usize)?;
                set(UI_SET_KEYBIT, &mut BUTTONS.clone())?;
                v.ioctl(UI_SET_EVBIT, EV_ABS as usize)?;
                for code in ABSES {
                    v.ioctl(UI_SET_ABSBIT, code as usize)?;
                    // struct uinput_abs_setup: code, padding, then input_absinfo (value, minimum, maximum, ...).
                    let mut setup = [0u8; 28];
                    setup[0..2].copy_from_slice(&code.to_ne_bytes());
                    setup[12..16].copy_from_slice(&ABS_MAX.to_ne_bytes());
                    v.ioctl(UI_ABS_SETUP, setup.as_ptr() as usize)?;
                }
            }
        }
        // struct uinput_setup: input_id (bus, vendor, product, version), name[80], ff_effects_max.
        let mut setup = [0u8; 92];
        setup[0..2].copy_from_slice(&0x06u16.to_ne_bytes()); // BUS_VIRTUAL
        let name = format!("cells sys-usb {} {id}", kind.word());
        setup[8..8 + name.len()].copy_from_slice(name.as_bytes());
        v.ioctl(UI_DEV_SETUP, setup.as_ptr() as usize)?;
        v.ioctl(UI_DEV_CREATE, 0)?;
        Ok(v)
    }

    fn send(&mut self, kind_type: u16, code: u16, value: i32) {
        // struct input_event: time (left zero: the kernel stamps it), type, code, value.
        let mut event = [0u8; 24];
        event[16..18].copy_from_slice(&kind_type.to_ne_bytes());
        event[18..20].copy_from_slice(&code.to_ne_bytes());
        event[20..24].copy_from_slice(&value.to_ne_bytes());
        let _ = self.0.write(&event);
    }
}

impl Drop for Virtual {
    fn drop(&mut self) {
        let _ = self.ioctl(UI_DEV_DESTROY, 0);
    }
}

/// cellsd's answer for a new device: yes only on an explicit yes.
fn may_use(kind: Kind) -> bool {
    let answer = (|| -> io::Result<String> {
        let mut socket = UnixStream::connect(ASK)?;
        socket.set_read_timeout(Some(Duration::from_secs(60)))?;
        socket.write_all(format!("{}\n", kind.word()).as_bytes())?;
        let mut line = String::new();
        BufReader::new(socket.take(16)).read_line(&mut line)?;
        Ok(line)
    })();
    answer.is_ok_and(|a| a.trim() == "yes")
}

struct Device {
    kind: Kind,
    output: Option<Virtual>,
    second: Instant,
    count: u32,
}

/// One connection from cellsd: sys-usb's stream. Its devices go away with it.
fn serve(mut from: UnixStream) {
    let mut devices: HashMap<u8, Device> = HashMap::new();
    let mut record = [0u8; RECORD];
    while from.read_exact(&mut record).is_ok() {
        let r = Record::decode(&record);
        match r.op {
            ADD if devices.len() < 16 && !devices.contains_key(&r.device) => {
                let Some(kind) = Kind::from_byte(r.kind) else { continue };
                let output = if may_use(kind) {
                    match Virtual::new(kind, r.device) {
                        Ok(v) => Some(v),
                        Err(e) => {
                            eprintln!("cells-input: {} {}: {e}", kind.word(), r.device);
                            None
                        }
                    }
                } else {
                    None
                };
                eprintln!("cells-input: {} {} from sys-usb: {}", kind.word(), r.device, if output.is_some() { "in use" } else { "refused" });
                devices.insert(r.device, Device { kind, output, second: Instant::now(), count: 0 });
            }
            EVENT => {
                let Some(d) = devices.get_mut(&r.device) else { continue };
                let Some(output) = d.output.as_mut() else { continue };
                if d.second.elapsed() >= Duration::from_secs(1) {
                    (d.second, d.count) = (Instant::now(), 0);
                }
                d.count += 1;
                if d.count > RATE && r.kind_type != EV_SYN {
                    continue;
                }
                if let Some((t, c, v)) = allowed(d.kind, r.kind_type, r.code, r.value) {
                    output.send(t, c, v);
                }
            }
            REMOVE => {
                devices.remove(&r.device);
            }
            _ => {}
        }
    }
}

fn main() {
    // Socket activation: systemd passes the listening socket as fd 3.
    let ours = std::env::var("LISTEN_PID").ok().and_then(|p| p.parse::<u32>().ok()) == Some(std::process::id());
    if !ours || std::env::var("LISTEN_FDS").as_deref() != Ok("1") {
        eprintln!("cells-input: start me through cells-input.socket");
        exit(2);
    }
    let listener = unsafe { UnixListener::from_raw_fd(3) };
    for connection in listener.incoming() {
        match connection {
            Ok(c) => serve(c),
            Err(e) => eprintln!("cells-input: {e}"),
        }
    }
}
