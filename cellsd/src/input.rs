//! The USB input proxy: keyboards, mice and tablets on sys-usb's controllers, used on the host desktop. sys-usb's
//! agent (`cells-agent input-events`) turns each device's evdev events into fixed-size records; cellsd passes them,
//! unread, to `cells-input` on the host, which checks every record against the device's kind and replays the rest
//! through /dev/uinput. A new keyboard needs the owner's yes first (/etc/cells/input.conf), as a fake keyboard can
//! type commands. Nothing here trusts sys-usb.

/// One record: op, device, kind, 0, type, code, value, 0 (little-endian).
pub const RECORD: usize = 16;

pub const ADD: u8 = 1;
pub const EVENT: u8 = 2;
pub const REMOVE: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Keyboard = 1,
    Mouse = 2,
    Tablet = 3,
}

impl Kind {
    pub fn from_byte(b: u8) -> Option<Kind> {
        match b {
            1 => Some(Kind::Keyboard),
            2 => Some(Kind::Mouse),
            3 => Some(Kind::Tablet),
            _ => None,
        }
    }
    /// The word in input.conf and the ask, and the policy service named in the prompt.
    pub fn word(self) -> &'static str {
        match self {
            Kind::Keyboard => "keyboard",
            Kind::Mouse => "mouse",
            Kind::Tablet => "tablet",
        }
    }
    pub fn service(self) -> &'static str {
        match self {
            Kind::Keyboard => "cells.InputKeyboard",
            Kind::Mouse => "cells.InputMouse",
            Kind::Tablet => "cells.InputTablet",
        }
    }
}

pub const EV_SYN: u16 = 0;
pub const EV_KEY: u16 = 1;
pub const EV_REL: u16 = 2;
pub const EV_ABS: u16 = 3;

/// Keys a keyboard may send: KEY_ESC (1) to KEY_MICMUTE (248). No buttons, no special codes.
pub const KEYS: std::ops::RangeInclusive<u16> = 1..=248;
/// Mouse buttons: BTN_LEFT to BTN_TASK.
pub const BUTTONS: std::ops::RangeInclusive<u16> = 0x110..=0x117;
/// REL_X, REL_Y, REL_HWHEEL, REL_WHEEL, REL_WHEEL_HI_RES, REL_HWHEEL_HI_RES.
pub const RELS: [u16; 6] = [0x00, 0x01, 0x06, 0x08, 0x0b, 0x0c];
/// ABS_X, ABS_Y, in 0..=ABS_MAX: sys-usb scales each tablet to this range.
pub const ABSES: [u16; 2] = [0x00, 0x01];
pub const ABS_MAX: i32 = 32767;
/// Larger relative moves than this are clamped: no device moves that far in one report.
pub const REL_LIMIT: i32 = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    pub op: u8,
    pub device: u8,
    pub kind: u8,
    pub kind_type: u16,
    pub code: u16,
    pub value: i32,
}

impl Record {
    pub fn encode(&self) -> [u8; RECORD] {
        let mut b = [0u8; RECORD];
        b[0] = self.op;
        b[1] = self.device;
        b[2] = self.kind;
        b[4..6].copy_from_slice(&self.kind_type.to_le_bytes());
        b[6..8].copy_from_slice(&self.code.to_le_bytes());
        b[8..12].copy_from_slice(&self.value.to_le_bytes());
        b
    }
    pub fn decode(b: &[u8; RECORD]) -> Record {
        Record {
            op: b[0],
            device: b[1],
            kind: b[2],
            kind_type: u16::from_le_bytes([b[4], b[5]]),
            code: u16::from_le_bytes([b[6], b[7]]),
            value: i32::from_le_bytes([b[8], b[9], b[10], b[11]]),
        }
    }
}

/// What a device of this kind may send, as the host replays it: None drops the event. Values are clamped to sane
/// ranges, never trusted.
pub fn allowed(kind: Kind, kind_type: u16, code: u16, value: i32) -> Option<(u16, u16, i32)> {
    match (kind, kind_type) {
        (_, EV_SYN) if code == 0 => Some((EV_SYN, 0, 0)),
        (Kind::Keyboard, EV_KEY) if KEYS.contains(&code) => Some((EV_KEY, code, value.clamp(0, 2))),
        (Kind::Mouse | Kind::Tablet, EV_KEY) if BUTTONS.contains(&code) => Some((EV_KEY, code, value.clamp(0, 1))),
        (Kind::Mouse, EV_REL) if RELS.contains(&code) => Some((EV_REL, code, value.clamp(-REL_LIMIT, REL_LIMIT))),
        (Kind::Tablet, EV_ABS) if ABSES.contains(&code) => Some((EV_ABS, code, value.clamp(0, ABS_MAX))),
        _ => None,
    }
}

/// /etc/cells/input.conf: `keyboard = ask`, `mouse = allow`, `tablet = allow` (the defaults), each allow, ask or deny.
/// A word it does not know is deny.
pub fn decision(conf: &str, kind: Kind) -> &'static str {
    let set = conf.lines().filter_map(|l| l.split('#').next()?.split_once('=')).find(|(k, _)| k.trim() == kind.word());
    match set.map(|(_, v)| v.trim()) {
        Some("allow") => "allow",
        Some("ask") => "ask",
        Some(_) => "deny",
        None if kind == Kind::Keyboard => "ask",
        None => "allow",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_round_trip() {
        let r = Record { op: EVENT, device: 3, kind: 0, kind_type: EV_REL, code: 1, value: -7 };
        assert_eq!(Record::decode(&r.encode()), r);
    }

    #[test]
    fn each_kind_sends_only_its_own_events() {
        assert_eq!(allowed(Kind::Keyboard, EV_KEY, 30, 1), Some((EV_KEY, 30, 1)));
        assert_eq!(allowed(Kind::Keyboard, EV_KEY, 0x110, 1), None, "a keyboard has no mouse buttons");
        assert_eq!(allowed(Kind::Keyboard, EV_REL, 0, 5), None, "nor does it move the pointer");
        assert_eq!(allowed(Kind::Mouse, EV_KEY, 30, 1), None, "a mouse cannot type");
        assert_eq!(allowed(Kind::Mouse, EV_REL, 0, 50_000), Some((EV_REL, 0, REL_LIMIT)));
        assert_eq!(allowed(Kind::Tablet, EV_ABS, 1, 99_999), Some((EV_ABS, 1, ABS_MAX)));
        assert_eq!(allowed(Kind::Tablet, EV_ABS, 0x2f, 1), None, "no multitouch slots");
        assert_eq!(allowed(Kind::Mouse, 4, 4, 1), None, "no scan codes or other types");
        assert_eq!(allowed(Kind::Keyboard, EV_SYN, 0, 99), Some((EV_SYN, 0, 0)));
    }

    #[test]
    fn keyboards_ask_and_pointers_are_allowed_unless_set() {
        assert_eq!(decision("", Kind::Keyboard), "ask");
        assert_eq!(decision("", Kind::Mouse), "allow");
        assert_eq!(decision("keyboard = allow # mine\nmouse=deny\n", Kind::Keyboard), "allow");
        assert_eq!(decision("mouse=deny\n", Kind::Mouse), "deny");
        assert_eq!(decision("tablet = maybe\n", Kind::Tablet), "deny");
    }
}
