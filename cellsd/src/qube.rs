//! Qube definitions: one TOML file per qube, `/etc/cells/qubes.d/NAME.toml`.
use std::{
    collections::BTreeMap,
    fs,
    net::{Ipv4Addr, Ipv6Addr},
    path::Path,
};

use serde::{Deserialize, Serialize};

pub type Result<T> = std::result::Result<T, String>;

/// Border colours, in Qubes' order of trust.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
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

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Qube {
    /// Fixes the qube's address, MAC and vsock CID, so none of them change when another qube is added.
    pub id: u8,
    /// Empty for standalone qubes.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub template: String,
    pub label: Label,
    /// Attached to sys-firewall when true; no network card at all when false.
    #[serde(default)]
    pub network: bool,
    /// Attached to the lab network of sys-bridge, next to `network` or without it. Qubes there reach each other freely.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bridge: bool,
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
    /// nftables rules for this qube's traffic, applied in sys-firewall in order, before the default (accept).
    /// Each is matched against packets from this qube only, for example "tcp dport 25 drop".
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub firewall: Vec<String>,
    /// A full VM with its own disk, like Qubes' standalone HVMs, run by QEMU. No template, no agent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub standalone: bool,
    /// A sound card, played through the desktop's PipeWire by a backend of the qube's own (cells-sound@ID). Not for
    /// standalone qubes: QEMU runs those, and the backend speaks to crosvm.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub audio: bool,
    /// With audio: the card can also record, from the desktop's default microphone. Off unless asked for.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub microphone: bool,
    /// Standalone qubes only: a virtual IOMMU, and Intel e1000e cards instead of virtio, so a hypervisor inside (Qubes
    /// OS) can pass its network card to a VM of its own. QEMU emulates both; no host device is involved.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub iommu: bool,
    /// An installer ISO in /var/lib/cells/isos, attached while set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iso: Option<String>,
    /// The template of disposables this qube opens (`@dispvm`); otherwise the first qube marked disposable_template.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_dispvm: Option<String>,
    /// Size of a template qube's private volume (/home and /rw). It only grows: raising it takes effect at the
    /// next start, while the qube is stopped.
    #[serde(default = "default_private", skip_serializing_if = "is_default_private")]
    pub private_gb: u32,
    /// Size of a standalone qube's disk, made sparse on first start.
    #[serde(default = "default_disk", skip_serializing_if = "is_default_disk")]
    pub disk_gb: u32,
}

fn default_private() -> u32 {
    10
}
fn is_default_private(n: &u32) -> bool {
    *n == default_private()
}
fn default_disk() -> u32 {
    64
}
fn is_default_disk(n: &u32) -> bool {
    *n == default_disk()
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
/// The qube makes this one itself, from its MAC; the host lets no other through (libexec/cells/net).
pub fn address6(id: u8) -> Ipv6Addr {
    Ipv6Addr::new(0xfdce, 0x1102, 0x137, 1, 0xce, 0x11ff, 0xfe01, id.into())
}
pub fn mac(id: u8) -> String {
    format!("02:ce:11:01:00:{id:02x}")
}
/// The SELinux level of a qube's VMM and files: a category of its own, as sVirt gives each VM. The VMM domains are
/// MCS-constrained, so one qube's VMM cannot open another's files, even with the same domain and a bug in DAC.
pub fn level(id: u8) -> String {
    format!("s0:c{id}")
}
pub fn cid(id: u8) -> u32 {
    1000 + u32::from(id)
}
/// Names of interfaces are limited to 15 bytes, so they carry the id and not the name.
pub fn tap(id: u8) -> String {
    format!("ct-q{id}")
}

/// The same three for the lab network. sys-bridge leases these addresses by MAC, so they never change either.
pub fn lab_address(id: u8) -> Ipv4Addr {
    Ipv4Addr::new(10, 138, 0, id)
}
pub fn lab_mac(id: u8) -> String {
    format!("02:ce:11:02:00:{id:02x}")
}
pub fn lab_tap(id: u8) -> String {
    format!("ct-b{id}")
}

/// Names end up in paths, unit names, window titles and policy files.
pub fn valid_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    (1..=31).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// A rule is a fragment of an nftables rule. sys-firewall trusts the host, but the rule must stay one rule:
/// no statements other than the verdict, no newlines, no comments.
pub fn valid_rule(rule: &str) -> bool {
    let words: Vec<&str> = rule.split_whitespace().collect();
    let allowed = |w: &&str| w.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b".:/,{}-".contains(&b));
    (1..=200).contains(&rule.len())
        && rule.bytes().all(|b| b == b' ' || b.is_ascii_graphic())
        && words.iter().all(allowed)
        && matches!(words.last(), Some(&"accept" | &"drop" | &"reject"))
        && words.iter().filter(|w| matches!(**w, "accept" | "drop" | "reject" | "jump" | "goto" | "queue")).count() == 1
}

/// The rules sys-firewall gets for all qubes, one per line, each limited to the qube's own addresses. A rule that names
/// neither IPv4 nor IPv6 applies to both: "tcp dport 25 drop" must not leave IPv6 open.
pub fn firewall_rules<'a>(qubes: impl IntoIterator<Item = &'a Qube>) -> Vec<String> {
    let mut rules = Vec::new();
    for qube in qubes.into_iter().filter(|q| q.network) {
        for rule in &qube.firewall {
            let names = |words: &[&str]| rule.split_whitespace().any(|w| words.contains(&w));
            if !names(&["ip6", "icmpv6"]) {
                rules.push(format!("ip saddr {} {rule}", address(qube.id)));
            }
            if !names(&["ip", "icmp", "arp"]) {
                rules.push(format!("ip6 saddr {} {rule}", address6(qube.id)));
            }
        }
    }
    rules
}

pub fn to_toml(qube: &Qube) -> String {
    toml::to_string(qube).expect("a qube always serialises")
}

/// The lowest id no other qube uses.
pub fn free_id(qubes: &BTreeMap<String, Qube>) -> Result<u8> {
    (FIRST_ID..=LAST_ID).find(|id| qubes.values().all(|q| q.id != *id)).ok_or_else(|| "no free qube id left".into())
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
    if qube.default_dispvm.as_deref().is_some_and(|d| !valid_name(d)) {
        return Err(format!("{name}: bad default_dispvm name"));
    }
    if !(1..=1024).contains(&qube.private_gb) {
        return Err(format!("{name}: private_gb must be 1 to 1024"));
    }
    if qube.standalone {
        if !qube.template.is_empty() || qube.disposable_template {
            return Err(format!("{name}: a standalone qube has no template and makes no disposables"));
        }
        if !(8..=4096).contains(&qube.disk_gb) {
            return Err(format!("{name}: disk_gb must be 8 to 4096"));
        }
        if let Some(iso) = &qube.iso {
            // A file name in the ISO directory, never a path.
            let ok = iso.ends_with(".iso") && iso.len() <= 200 && iso.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) && !iso.starts_with('.');
            if !ok {
                return Err(format!("{name}: iso must be a file name in /var/lib/cells/isos ending in .iso"));
            }
        }
    } else if !valid_name(&qube.template) || qube.iso.is_some() || qube.iommu {
        return Err(format!("{name}: bad template name, or an iso or iommu on a qube that is not standalone"));
    }
    if qube.standalone && qube.audio {
        return Err(format!("{name}: audio is for qubes from templates; a standalone qube's QEMU has none"));
    }
    if qube.microphone && !qube.audio {
        return Err(format!("{name}: microphone needs audio"));
    }
    if let Some(bad) = qube.firewall.iter().find(|r| !valid_rule(r)) {
        return Err(format!("{name}: firewall rule {bad:?} is not allowed (words, addresses and ports, ending in accept, drop or reject)"));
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
    fn levels_differ_per_qube() {
        assert_eq!(level(10), "s0:c10");
        assert_ne!(level(10), level(11));
    }

    #[test]
    fn defaults_are_the_safe_choices() {
        let q = parse("work", WORK).unwrap();
        assert!(!q.network && !q.bridge && !q.nested && !q.autostart && !q.disposable_template);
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
    fn firewall_rules_stay_single_rules_for_their_own_qube() {
        let q = parse("work", &format!("{WORK}network = true\nfirewall = [\"tcp dport 25 drop\", \"ip daddr 192.168.0.0/16 reject\"]\n")).unwrap();
        let expected = [
            "ip saddr 10.137.1.10 tcp dport 25 drop",
            "ip6 saddr fdce:1102:137:1:ce:11ff:fe01:a tcp dport 25 drop",
            "ip saddr 10.137.1.10 ip daddr 192.168.0.0/16 reject",
        ];
        assert_eq!(firewall_rules([&q]), expected);
        let q = parse("work", &format!("{WORK}network = true\nfirewall = [\"ip6 daddr 2001:db8::/32 drop\"]\n")).unwrap();
        assert_eq!(firewall_rules([&q]), ["ip6 saddr fdce:1102:137:1:ce:11ff:fe01:a ip6 daddr 2001:db8::/32 drop"]);
        for bad in ["tcp dport 25", "drop; flush ruleset", "accept\naccept", "accept comment \"x\"", "drop accept", "jump x drop", "DROP", ""] {
            assert!(!valid_rule(bad), "{bad:?}");
        }
        let offline = parse("vault", "id = 11\ntemplate = \"t\"\nlabel = \"black\"\nfirewall = [\"drop\"]\n").unwrap();
        assert!(firewall_rules([&offline]).is_empty(), "no network, nothing to filter");
    }

    #[test]
    fn written_definitions_read_back_the_same() {
        let q = parse("work", &format!("{WORK}network = true\nfirewall = [\"tcp dport 25 drop\"]\n")).unwrap();
        assert_eq!(parse("work", &to_toml(&q)).unwrap(), q);
        let mut all = BTreeMap::new();
        all.insert("work".to_owned(), q);
        assert_eq!(free_id(&all), Ok(11));
    }

    #[test]
    fn standalone_qubes_take_an_iso_by_name_only() {
        let base = "id = 20\nlabel = \"red\"\nstandalone = true\n";
        let q = parse("qubes", &format!("{base}iso = \"Qubes-R4.3.0-x86_64.iso\"\nnested = true\n")).unwrap();
        assert_eq!((q.disk_gb, q.template.as_str()), (64, ""));
        assert_eq!(parse("qubes", &to_toml(&q)).unwrap(), q);
        for bad in ["../x.iso", "/etc/shadow.iso", "x.img", ".x.iso", "a b.iso"] {
            assert!(parse("qubes", &format!("{base}iso = \"{bad}\"\n")).is_err(), "{bad}");
        }
        assert!(parse("qubes", &format!("{base}template = \"fedora-minimal\"\n")).is_err());
        assert!(parse("work", &format!("{WORK}iso = \"x.iso\"\n")).is_err(), "only standalone qubes boot ISOs");
        assert!(parse("work", &format!("{WORK}iommu = true\n")).is_err(), "only standalone qubes have a virtual IOMMU");
        assert!(parse("work", &format!("{WORK}microphone = true\n")).is_err(), "a microphone needs audio");
        assert!(parse("work", &format!("{WORK}audio = true\nmicrophone = true\n")).unwrap().microphone);
        assert!(parse("qubes", &format!("{base}audio = true\n")).is_err(), "standalone qubes have no audio");
        assert!(parse("qubes", &format!("{base}iommu = true\n")).unwrap().iommu);
    }

    #[test]
    fn a_qube_can_name_its_disposable_template() {
        let q = parse("work", &format!("{WORK}default_dispvm = \"offline-dvm\"\n")).unwrap();
        assert_eq!((q.default_dispvm.as_deref(), parse("work", &to_toml(&q)).unwrap()), (Some("offline-dvm"), q.clone()));
        assert!(parse("work", &format!("{WORK}default_dispvm = \"../x\"\n")).is_err());
    }

    #[test]
    fn private_volumes_have_a_size() {
        assert_eq!(parse("work", WORK).unwrap().private_gb, 10);
        let q = parse("work", &format!("{WORK}private_gb = 40\n")).unwrap();
        assert_eq!((q.private_gb, parse("work", &to_toml(&q)).unwrap()), (40, q.clone()));
        assert!(parse("work", &format!("{WORK}private_gb = 0\n")).is_err());
    }

    #[test]
    fn the_lab_network_is_apart_from_the_other() {
        let q = parse("lab", &format!("{WORK}bridge = true\n")).unwrap();
        assert!(q.bridge && !q.network);
        assert_eq!(parse("lab", &to_toml(&q)).unwrap(), q);
        assert_eq!((lab_address(10).to_string(), lab_mac(10), lab_tap(10)), ("10.138.0.10".into(), "02:ce:11:02:00:0a".into(), "ct-b10".into()));
    }

    #[test]
    fn tap_names_fit() {
        assert!(tap(250).len() <= 15 && lab_tap(250).len() <= 15);
    }
}
