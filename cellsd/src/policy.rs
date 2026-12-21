//! Which qube may ask which other qube for what: `/etc/cells/policy.d/*.policy`.
//!
//! One rule per line, first match wins, no match means deny:
//!
//! ```text
//! SERVICE        SOURCE    TARGET    ACTION
//! cells.Filecopy work      personal  ask
//! cells.OpenURL  @anyvm    @dispvm   allow
//! *              @anyvm    @anyvm    deny
//! ```
//!
//! `@anyvm` matches named qubes and disposables, never the host. `@dispvm` as a target is a new disposable.
use std::{fs, path::Path};

use crate::{
    qube::{valid_name, Result},
    request::valid_service,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Allow,
    Ask,
    Deny,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Who {
    Any,
    NewDisposable,
    Named(String),
}

#[derive(Debug)]
struct Rule {
    service: Option<String>, // None: any service
    source: Who,
    target: Who,
    action: Action,
}

#[derive(Debug, Default)]
pub struct Policy(Vec<Rule>);

/// The target a request may name for a new disposable.
pub const NEW_DISPOSABLE: &str = "@dispvm";

impl Who {
    fn parse(word: &str) -> Result<Who> {
        match word {
            "@anyvm" => Ok(Who::Any),
            NEW_DISPOSABLE => Ok(Who::NewDisposable),
            name if valid_name(name) => Ok(Who::Named(name.into())),
            _ => Err(format!("{word:?} is not a qube")),
        }
    }

    fn matches(&self, name: &str) -> bool {
        match self {
            // A new disposable must be granted by name: it is started on request.
            Who::Any => valid_name(name) && name != "host",
            Who::NewDisposable => name == NEW_DISPOSABLE,
            Who::Named(n) => n == name,
        }
    }
}

impl Policy {
    pub fn parse(text: &str) -> Result<Policy> {
        let mut rules = Vec::new();
        for (number, line) in text.lines().enumerate() {
            let line = line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let fail = |why: String| format!("line {}: {why}", number + 1);
            let words: Vec<&str> = line.split_whitespace().collect();
            let [service, source, target, action] = words[..] else {
                return Err(fail("want SERVICE SOURCE TARGET ACTION".into()));
            };
            let service = match service {
                "*" => None,
                s if valid_service(s) => Some(s.to_owned()),
                s => return Err(fail(format!("{s:?} is not a service"))),
            };
            let source = Who::parse(source).map_err(fail)?;
            if source == Who::NewDisposable {
                return Err(fail("@dispvm can only be a target".into()));
            }
            let action = match action {
                "allow" => Action::Allow,
                "ask" => Action::Ask,
                "deny" => Action::Deny,
                a => return Err(fail(format!("{a:?} is not an action"))),
            };
            rules.push(Rule { service, source, target: Who::parse(target).map_err(fail)?, action });
        }
        Ok(Policy(rules))
    }

    /// Files in name order. Any error refuses the whole policy, and the caller then denies everything:
    /// skipping a bad line could skip the deny in front of an allow.
    pub fn load(dir: &Path) -> Result<Policy> {
        let mut files: Vec<_> = fs::read_dir(dir)
            .and_then(|entries| entries.map(|e| e.map(|e| e.path())).collect::<std::io::Result<_>>())
            .map_err(|e| format!("{}: {e}", dir.display()))?;
        files.retain(|p: &std::path::PathBuf| p.extension().is_some_and(|e| e == "policy"));
        files.sort();
        let mut policy = Policy::default();
        for file in files {
            let text = fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
            policy.0.extend(Policy::parse(&text).map_err(|e| format!("{}: {e}", file.display()))?.0);
        }
        Ok(policy)
    }

    pub fn decide(&self, service: &str, source: &str, target: &str) -> Action {
        // Never a rule's business: a qube talking to itself or to the host.
        if source == target || target == "host" || !valid_service(service) {
            return Action::Deny;
        }
        self.0
            .iter()
            .find(|r| r.service.as_deref().is_none_or(|s| s == service) && r.source.matches(source) && r.target.matches(target))
            .map_or(Action::Deny, |r| r.action)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decide(rules: &str, service: &str, source: &str, target: &str) -> Action {
        Policy::parse(rules).unwrap().decide(service, source, target)
    }

    #[test]
    fn nothing_is_allowed_by_default() {
        assert_eq!(decide("", "cells.Filecopy", "work", "personal"), Action::Deny);
        assert_eq!(decide("cells.Filecopy work personal allow", "cells.Filecopy", "personal", "work"), Action::Deny);
        assert_eq!(decide("cells.Filecopy work personal allow", "cells.OpenURL", "work", "personal"), Action::Deny);
    }

    #[test]
    fn first_match_wins() {
        let rules = "cells.Filecopy bank @anyvm deny\ncells.Filecopy @anyvm @anyvm ask # everyone else\n";
        assert_eq!(decide(rules, "cells.Filecopy", "bank", "work"), Action::Deny);
        assert_eq!(decide(rules, "cells.Filecopy", "work", "bank"), Action::Ask);
    }

    #[test]
    fn wildcards_do_not_reach_the_host_or_new_disposables() {
        let all = "* @anyvm @anyvm allow";
        assert_eq!(decide(all, "cells.Filecopy", "work", "personal"), Action::Allow);
        assert_eq!(decide(all, "cells.Filecopy", "work", "host"), Action::Deny);
        assert_eq!(decide(all, "cells.Filecopy", "work", NEW_DISPOSABLE), Action::Deny);
        assert_eq!(decide(all, "cells.Filecopy", "work", "work"), Action::Deny);
        assert_eq!(decide("cells.OpenURL @anyvm @dispvm allow", "cells.OpenURL", "work", NEW_DISPOSABLE), Action::Allow);
        assert_eq!(decide("* work host allow", "cells.Filecopy", "work", "host"), Action::Deny);
    }

    #[test]
    fn any_mistake_refuses_the_whole_policy() {
        for bad in [
            "cells.Filecopy work personal",
            "cells.Filecopy work personal alow",
            "cells.Filecopy work personal allow extra",
            "cells.Filecopy @anywm personal allow",
            "cells.Filecopy @dispvm personal allow",
            "../x work personal allow",
        ] {
            let error = Policy::parse(&format!("# ok\n{bad}\n")).unwrap_err();
            assert!(error.starts_with("line 2:"), "{bad}: {error}");
        }
    }
}
