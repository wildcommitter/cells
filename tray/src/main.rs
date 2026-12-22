//! cells-tray: the devices icon in the bar, like Qubes' devices widget. Lists sys-usb's USB devices and lends them
//! to qubes. It only talks to cellsd; cellsd checks and cleans everything sys-usb says before it gets here.
use std::{
    io::{self, BufReader, Read},
    os::unix::net::UnixStream,
    thread,
    time::Duration,
};

use cells::control::{self, SOCKET};
use ksni::{
    blocking::TrayMethods,
    menu::{CheckmarkItem, StandardItem, SubMenu},
    MenuItem, ToolTip,
};

/// One device: bus id, vendor:product, description, and the qube it is lent to ("-" for none).
#[derive(Clone, Debug, PartialEq)]
struct Device {
    busid: String,
    id: String,
    description: String,
    lent_to: Option<String>,
}

#[derive(Default)]
struct Devices {
    devices: Vec<Device>,
    /// Qubes that can take a device: all but standalone qubes.
    qubes: Vec<String>,
    /// Why there is no list, when there is none.
    problem: Option<String>,
}

fn request(words: &[&str]) -> io::Result<String> {
    let mut socket = UnixStream::connect(SOCKET)?;
    control::send(&mut socket, words)?;
    let mut reader = BufReader::new(socket);
    match control::receive(&mut reader)? {
        Some(answer) if answer[0] == "ok" => {
            let mut text = String::new();
            reader.read_to_string(&mut text)?;
            Ok(text)
        }
        Some(answer) => Err(io::Error::other(answer[1..].join(" "))),
        None => Err(io::Error::other("cellsd closed the connection")),
    }
}

fn parse_devices(text: &str) -> Vec<Device> {
    text.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            let [busid, id, description, to] = f[..] else { return None };
            Some(Device { busid: busid.into(), id: id.into(), description: description.into(), lent_to: (to != "-").then(|| to.into()) })
        })
        .collect()
}

fn parse_qubes(menu: &str) -> Vec<String> {
    menu.lines().filter_map(|l| l.split('\t').collect::<Vec<_>>().first().copied().map(String::from).filter(|_| !l.ends_with("\tstandalone"))).collect()
}

/// Underscores mark access keys in tray menus: a literal one is written twice.
fn label(s: &str) -> String {
    s.replace('_', "__")
}

/// Runs a request away from the menu, so a qube that has to boot first does not freeze it.
fn act(words: Vec<String>) {
    thread::spawn(move || {
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        if let Err(e) = request(&words) {
            eprintln!("cells-tray: {}: {e}", words.join(" "));
        }
    });
}

impl ksni::Tray for Devices {
    fn id(&self) -> String {
        "cells-devices".into()
    }
    fn title(&self) -> String {
        "USB devices".into()
    }
    fn icon_name(&self) -> String {
        "drive-removable-media".into()
    }
    fn tool_tip(&self) -> ToolTip {
        let lent = self.devices.iter().filter(|d| d.lent_to.is_some()).count();
        let description = match &self.problem {
            Some(p) => p.clone(),
            None => format!("{} in sys-usb, {lent} lent to qubes", self.devices.len()),
        };
        ToolTip { title: "USB devices".into(), description, ..Default::default() }
    }
    fn menu(&self) -> Vec<MenuItem<Self>> {
        if let Some(problem) = &self.problem {
            return vec![StandardItem { label: label(problem), enabled: false, ..Default::default() }.into()];
        }
        if self.devices.is_empty() {
            return vec![StandardItem { label: "No USB devices".into(), enabled: false, ..Default::default() }.into()];
        }
        self.devices
            .iter()
            .map(|d| {
                let mut items: Vec<MenuItem<Self>> = vec![StandardItem { label: label(&format!("{} {}", d.id, d.busid)), enabled: false, ..Default::default() }.into(), MenuItem::Separator];
                for qube in &self.qubes {
                    let here = d.lent_to.as_deref() == Some(qube.as_str());
                    let (busid, q) = (d.busid.clone(), qube.clone());
                    items.push(
                        CheckmarkItem {
                            label: label(&format!("Attach to {qube}")),
                            checked: here,
                            enabled: d.lent_to.is_none() || here,
                            activate: Box::new(move |_: &mut Self| {
                                let verb = if here { vec!["usb-detach".into(), busid.clone()] } else { vec!["usb-attach".into(), busid.clone(), q.clone()] };
                                act(verb);
                            }),
                            ..Default::default()
                        }
                        .into(),
                    );
                }
                if d.lent_to.is_some() {
                    let busid = d.busid.clone();
                    items.push(MenuItem::Separator);
                    items.push(StandardItem { label: "Detach".into(), activate: Box::new(move |_: &mut Self| act(vec!["usb-detach".into(), busid.clone()])), ..Default::default() }.into());
                }
                let title = match &d.lent_to {
                    Some(q) => format!("{} → {q}", d.description),
                    None => d.description.clone(),
                };
                SubMenu { label: label(&title), submenu: items, ..Default::default() }.into()
            })
            .collect()
    }
}

fn main() {
    // Noctalia, which shows tray icons, starts at the same moment: wait for it instead of giving up.
    let handle = match Devices::default().assume_sni_available(true).spawn() {
        Ok(h) => h,
        Err(e) => {
            eprintln!("cells-tray: no tray to show in: {e}");
            std::process::exit(1);
        }
    };
    loop {
        let devices = request(&["usb-list"]);
        let qubes = request(&["menu"]).map(|m| parse_qubes(&m)).unwrap_or_default();
        handle.update(|t| {
            match &devices {
                Ok(text) => (t.devices, t.problem) = (parse_devices(text), None),
                Err(e) => (t.devices, t.problem) = (Vec::new(), Some(format!("sys-usb: {e}"))),
            }
            t.qubes = qubes;
        });
        thread::sleep(Duration::from_secs(3));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_parse() {
        let d = parse_devices("1-1\t46f4:0001\tQEMU USB HARDDRIVE\twork\n2-1\t1234:abcd\tKeyboard\t-\nbad line");
        assert_eq!(d.len(), 2);
        assert_eq!((d[0].lent_to.as_deref(), d[1].lent_to.as_deref()), (Some("work"), None));
        assert_eq!(parse_qubes("work\tfedora-work\tqube\nfull\t\tstandalone\ndvm\tfedora-dvm\tdvm"), ["work", "dvm"]);
        assert_eq!(label("a_b"), "a__b");
    }
}
