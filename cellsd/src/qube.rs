//! Qube definitions: one TOML file per qube, `/etc/cells/qubes.d/NAME.toml`.
use std::{collections::BTreeMap, fs, net::Ipv4Addr, path::Path};

use serde::Deserialize;

pub type Result<T> = std::result::Result<T, String>;

/// Border colours, in Qubes' order of trust.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Label {
    Red,
    Orange,
    Yellow,
    Green,
    Gray,
    Blue,
    Purple,
    Black,
}

impl Label {
    pub fn colour(self) -> &'static str {
        match self {
            Label::Red => "#cc0000",
            Label::Orange => "#f57900",
            Label::Yellow => "#edd400",
            Label::Green => "#73d216",
            Label::Gray => "#888a85",
            Label::Blue => "#3465a4",
            Label::Purple => "#75507b",
            Label::Black => "#2e3436",
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Qube {
    /// Fixes the qube's address, MAC and vsock CID, so none of them change when another qube is added.
    pub id: u8,
    pub template: String,
    pub label: Label,
    /// Attached to sys-firewall when true; no network card at all when false.
    #[serde(default)]
    pub network: bool,
    #[serde(default = "default_memory")]
    pub memory: u32,
    #[serde(default = "default_vcpus")]
    pub vcpus: u8,
    /// Lets the qube run its own hypervisor. Off unless asked for: it exposes KVM's nested code.
    #[serde(default)]
    pub nested: bool,
    #[serde(default)]
    pub autostart: bool,
    /// Disposables are started from this qube; its own private volume is never kept.
    #[serde(default)]
    pub disposable_template: bool,
}

fn default_memory() -> u32 {
    1024
}
fn default_vcpus() -> u8 {
    2
}

/// First id of an ordinary qube. Lower ids belong to the network qubes, higher ones to disposables.
pub const FIRST_ID: u8 = 10;
pub const LAST_ID: u8 = 199;
pub const DISPOSABLE_IDS: std::ops::RangeInclusive<u8> = 200..=250;

pub fn address(id: u8) -> Ipv4Addr {
    Ipv4Addr::new(10, 137, 1, id)
}
pub fn mac(id: u8) -> String {
    format!("02:ce:11:01:00:{id:02x}")
}
pub fn cid(id: u8) -> u32 {
    1000 + u32::from(id)
}
/// Names of interfaces are limited to 15 bytes, so they carry the id and not the name.
pub fn tap(id: u8) -> String {
    format!("ct-q{id}")
}

/// Names end up in paths, unit names, window titles and policy files.
pub fn valid_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    (1..=31).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// Used by the system, or easy to mistake for it.
fn reserved(name: &str) -> bool {
    name == "host" || name == "dom0" || name.starts_with("sys-") || name.starts_with("disp")
}

pub fn parse(name: &str, text: &str) -> Result<Qube> {
    if !valid_name(name) || reserved(name) {
        return Err(format!("{name:?} is not a usable qube name"));
    }
    let qube: Qube = toml::from_str(text).map_err(|e| format!("{name}: {}", e.message()))?;
    if !(FIRST_ID..=LAST_ID).contains(&qube.id) {
        return Err(format!("{name}: id must be between {FIRST_ID} and {LAST_ID}"));
    }
    if !valid_name(&qube.template) {
        return Err(format!("{name}: bad template name"));
    }
    if !(256..=65536).contains(&qube.memory) || !(1..=64).contains(&qube.vcpus) {
        return Err(format!("{name}: memory must be 256 to 65536 MiB and vcpus 1 to 64"));
    }
    Ok(qube)
}

/// All definitions. One bad file is an error for all: a typo must not silently drop a qube.
pub fn load(dir: &Path) -> Result<BTreeMap<String, Qube>> {
    let mut qubes = BTreeMap::new();
    let mut ids = BTreeMap::new();
    let entries = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in entries {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.extension().is_none_or(|e| e != "toml") {
            continue;
        }
        let name = path.file_stem().and_then(|s| s.to_str()).ok_or("file name is not UTF-8")?.to_owned();
        let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let qube = parse(&name, &text)?;
        if let Some(other) = ids.insert(qube.id, name.clone()) {
            return Err(format!("{name} and {other} have the same id {}", qube.id));
        }
        qubes.insert(name, qube);
    }
    Ok(qubes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: &str = "id = 10\ntemplate = \"fedora-minimal\"\nlabel = \"blue\"\n";

    #[test]
    fn defaults_are_the_safe_choices() {
        let q = parse("work", WORK).unwrap();
        assert!(!q.network && !q.nested && !q.autostart && !q.disposable_template);
        assert_eq!((address(q.id).to_string(), mac(q.id), cid(q.id)), ("10.137.1.10".into(), "02:ce:11:01:00:0a".into(), 1010));
    }

    #[test]
    fn typos_are_errors() {
        assert!(parse("work", &format!("{WORK}netsted = true\n")).unwrap_err().contains("netsted"));
        assert!(parse("work", "id = 10\ntemplate = \"x\"\nlabel = \"pink\"\n").is_err());
        assert!(parse("work", &format!("{WORK}memory = 1\n")).is_err());
    }

    #[test]
    fn names_that_could_mislead_or_escape_are_refused() {
        for bad in ["", "Work", "a/b", "../x", "a b", "-a", "1a", "sys-net", "host", "dom0", "disp12", "a\n", &"a".repeat(32)] {
            assert!(parse(bad, WORK).is_err(), "{bad:?}");
        }
        assert!(parse("work", &WORK.replace("fedora-minimal", "../../etc/shadow")).is_err());
    }

    #[test]
    fn ids_stay_out_of_reserved_ranges_and_are_unique() {
        for id in [0, 1, 9, 200, 255] {
            assert!(parse("work", &WORK.replace("10", &id.to_string())).is_err(), "{id}");
        }
        let dir = std::env::temp_dir().join(format!("cells-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("work.toml"), WORK).unwrap();
        fs::write(dir.join("notes.txt"), "ignored").unwrap();
        assert_eq!(load(&dir).unwrap().len(), 1);
        fs::write(dir.join("bank.toml"), WORK).unwrap();
        assert!(load(&dir).unwrap_err().contains("same id"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn tap_names_fit() {
        assert!(tap(250).len() <= 15);
    }
}
