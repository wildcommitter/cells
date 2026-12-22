//! The programs of each template, for the host's launcher. Made at template build time
//! (guest/mkosi/app/mkosi.finalize) and shipped with the image in /usr/share/cells/apps/TEMPLATE/.
//! Nothing here comes from a running qube; every field is still checked before it reaches a desktop file.
use crate::qube::{valid_name, Result};
use serde::Deserialize;
use std::path::{Path, PathBuf};

pub const DIR: &str = "/usr/share/cells/apps";

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct App {
    pub id: String,
    pub name: String,
    pub exec: String,
    pub icon: Option<String>,
}

#[derive(Deserialize)]
struct Manifest {
    #[serde(default)]
    app: Vec<App>,
}

fn file_name(s: &str, max: usize) -> bool {
    (1..=max).contains(&s.len())
        && !s.starts_with('.')
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// What may go in a desktop file's Name: printable, no control characters, no line breaks.
fn printable(s: &str, max: usize) -> bool {
    (1..=max).contains(&s.chars().count()) && !s.chars().any(char::is_control)
}

impl App {
    fn check(&self) -> bool {
        file_name(&self.id, 128)
            && self.id.ends_with(".desktop")
            && printable(&self.name, 80)
            && printable(&self.exec, 1000)
            && self.icon.as_deref().is_none_or(|i| file_name(i, 128) && (i.ends_with(".svg") || i.ends_with(".png")))
    }
}

/// The programs of a template, dropping any entry that fails a check.
pub fn parse(text: &str) -> Result<Vec<App>> {
    let manifest: Manifest = toml::from_str(text).map_err(|e| e.to_string())?;
    Ok(manifest.app.into_iter().filter(App::check).collect())
}

pub fn dir(template: &str) -> Result<PathBuf> {
    if !valid_name(template) {
        return Err(format!("bad template name {template}"));
    }
    Ok(Path::new(DIR).join(template))
}

pub fn load(template: &str) -> Result<Vec<App>> {
    let path = dir(template)?.join("apps.toml");
    match std::fs::read_to_string(&path) {
        Ok(text) => parse(&text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bad_entries_are_dropped() {
        let text = r#"
[[app]]
id = "firefox.desktop"
name = "Firefox"
exec = "firefox"
icon = "firefox.svg"

[[app]]
id = "../evil.desktop"
name = "Evil"
exec = "x"

[[app]]
id = "nl.desktop"
name = "New\nline"
exec = "x"

[[app]]
id = "cmd.desktop"
name = "Cmd"
exec = "a\nb"

[[app]]
id = "icon.desktop"
name = "Icon"
exec = "x"
icon = "../../etc/shadow.png"
"#;
        let apps = parse(text).unwrap();
        assert_eq!(apps.len(), 1);
        assert_eq!((apps[0].id.as_str(), apps[0].icon.as_deref()), ("firefox.desktop", Some("firefox.svg")));
    }

    #[test]
    fn template_names_are_checked() {
        assert!(dir("../x").is_err() && dir("fedora-work").is_ok());
    }
}
