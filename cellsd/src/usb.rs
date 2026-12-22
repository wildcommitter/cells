//! USB devices of sys-usb, lent to other qubes over USB/IP. sys-usb is untrusted: everything it says is checked
//! here before it reaches cellctl, the tray, or a menu.
use crate::qube::Result;

/// Cloud Hypervisor's vsock for sys-usb: a Unix socket on the host ("hybrid vsock").
pub const SYS_USB_VSOCK: &str = "/var/lib/cells/run/sys/sys-usb.vsock";

#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    pub busid: String,
    /// vendor:product, four hex digits each.
    pub id: String,
    /// What the device says it is, reduced to safe characters.
    pub description: String,
}

/// A USB bus id as the kernel writes it: BUS-PORT[.PORT]..., such as 1-2 or 3-1.4.2.
pub fn valid_busid(s: &str) -> bool {
    let Some((bus, ports)) = s.split_once('-') else { return false };
    let number = |p: &str| (1..=3).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit());
    s.len() <= 32 && number(bus) && ports.split('.').all(number)
}

fn valid_id(s: &str) -> bool {
    let Some((v, p)) = s.split_once(':') else { return false };
    [v, p].iter().all(|h| h.len() == 4 && h.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Letters, digits, spaces and a little punctuation, at most 64 characters: no markup, no escapes, no newlines.
pub fn clean(s: &str) -> String {
    let kept: String = s.chars().filter(|c| c.is_ascii_alphanumeric() || " .,:;_+()/-".contains(*c)).take(64).collect();
    kept.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// sys-usb's list (cells.USBList): BUSID, VENDOR:PRODUCT, DESCRIPTION, STATE, tab-separated. Bad lines are dropped.
pub fn parse_list(text: &str) -> Vec<Device> {
    text.lines()
        .take(128)
        .filter_map(|line| {
            let f: Vec<&str> = line.split('\t').collect();
            let [busid, id, description, _state] = f[..] else { return None };
            if !valid_busid(busid) || !valid_id(id) {
                return None;
            }
            let description = match clean(description) {
                d if d.is_empty() => "USB device".to_owned(),
                d => d,
            };
            Some(Device { busid: busid.into(), id: id.to_ascii_lowercase(), description })
        })
        .collect()
}

/// sys-usb's answer to cells.USBExport: "ok DEVID SPEED".
pub fn parse_export(line: &str) -> Result<(u32, u32)> {
    let f: Vec<&str> = line.split(' ').collect();
    match f[..] {
        ["ok", devid, speed] => {
            let devid: u32 = devid.parse().map_err(|_| "sys-usb sent a bad device id")?;
            let speed: u32 = speed.parse().map_err(|_| "sys-usb sent a bad speed")?;
            if !(1..=6).contains(&speed) {
                return Err("sys-usb sent a bad speed".into());
            }
            Ok((devid, speed))
        }
        _ => Err(format!("sys-usb refused: {}", clean(line))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bus_ids() {
        for ok in ["1-1", "3-1.4.2", "12-3"] {
            assert!(valid_busid(ok), "{ok}");
        }
        for bad in ["", "1", "1-", "-1", "1-1;rm", "../1-1", "1-1\n", "a-1", "1-1..2"] {
            assert!(!valid_busid(bad), "{bad:?}");
        }
    }

    #[test]
    fn lists_from_sys_usb_are_cleaned() {
        let text = "1-1\t46f4:0001\tQEMU QEMU USB HARDDRIVE\tfree\n\
                    1-2\tzzzz:0001\tbad id\tfree\n\
                    ../x\t46f4:0001\tbad busid\tfree\n\
                    2-1\t1234:ABCD\t<b>\x1b[31mEvil</b> \u{202e}name\tlent\n\
                    3-1\t1234:abcd\t\tfree\n";
        let list = parse_list(text);
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].description, "QEMU QEMU USB HARDDRIVE");
        assert_eq!((list[1].id.as_str(), list[1].description.as_str()), ("1234:abcd", "b31mEvil/b name"));
        assert_eq!(list[2].description, "USB device");
    }

    #[test]
    fn export_answers() {
        assert_eq!(parse_export("ok 65538 3").unwrap(), (65538, 3));
        assert!(parse_export("ok 1 9").is_err() && parse_export("ok x 3").is_err() && parse_export("error no").is_err());
    }
}
