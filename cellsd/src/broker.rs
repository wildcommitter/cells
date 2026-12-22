//! Host side of a call from one qube to another: who is asking, may they, and then only copy bytes.
//! The host never looks at the data.
use std::{io::Write, os::unix::net::UnixStream};

use crate::{
    policy::{Action, Policy},
    qube::Result,
    request, stream,
};

/// What the broker needs from the rest of cellsd.
pub trait Host {
    /// The running qube behind a connection. The kernel sets the CID; a guest cannot choose it.
    fn name_of(&self, cid: u32) -> Option<String>;
    /// Loaded for every call, so an edit applies at once.
    fn policy(&self) -> Result<Policy>;
    /// Ask the person at the screen. False unless they clearly agree.
    fn ask(&self, service: &str, source: &str, target: &str) -> bool;
    /// Connect to a qube's agent, starting the qube or a new disposable if needed.
    /// Returns the actual name of the target.
    /// Connects to `target` for a call from `source`, which picks the template of a new disposable.
    fn connect(&self, source: &str, target: &str) -> Result<(String, UnixStream)>;
    /// The call is over. Disposables that were started for it end here.
    fn done(&self, target: &str);
    fn log(&self, line: &str);
}

pub fn handle(host: &impl Host, cid: u32, mut guest: UnixStream) {
    let Some(source) = host.name_of(cid) else {
        return host.log(&format!("refused a connection from unknown CID {cid}"));
    };
    if stream::handshake_timeout(&guest, true).is_err() {
        return;
    }
    let line = request::read_line(&mut guest).unwrap_or_default();
    let Ok((service, target)) = request::parse("call", &line) else {
        host.log(&format!("{source}: bad request"));
        let _ = guest.write_all(b"denied\n");
        return;
    };
    match open(host, &source, service, target) {
        Ok((name, agent)) => {
            if guest.write_all(b"ok\n").is_err() || stream::handshake_timeout(&guest, false).is_err() {
                return host.done(&name);
            }
            host.log(&format!("{service} {source} -> {name}: started"));
            match stream::splice(guest, agent) {
                Ok((there, back)) => host.log(&format!("{service} {source} -> {name}: done, {there} bytes there, {back} back")),
                Err(e) => host.log(&format!("{service} {source} -> {name}: {e}")),
            }
            host.done(&name);
        }
        // The source learns only that it was refused, not why or whether the target exists.
        Err(why) => {
            host.log(&format!("{service} {source} -> {target}: {why}"));
            let _ = guest.write_all(b"denied\n");
        }
    }
}

fn open(host: &impl Host, source: &str, service: &str, target: &str) -> Result<(String, UnixStream)> {
    let policy = host.policy().map_err(|e| format!("denied, the policy has an error: {e}"))?;
    match policy.decide(service, source, target) {
        Action::Deny => return Err("denied by policy".into()),
        Action::Ask if !host.ask(service, source, target) => return Err("denied by the user".into()),
        Action::Ask | Action::Allow => {}
    }
    let (name, agent) = host.connect(source, target)?;
    match serve(agent, service, source) {
        Ok(agent) => Ok((name, agent)),
        Err(e) => {
            host.done(&name);
            Err(e)
        }
    }
}

/// Ask an agent to run a service. Also used by the host itself, with the source `host`.
pub fn serve(mut agent: UnixStream, service: &str, source: &str) -> Result<UnixStream> {
    let fail = |e: std::io::Error| format!("agent: {e}");
    stream::handshake_timeout(&agent, true).map_err(fail)?;
    agent.write_all(format!("serve {service} {source}\n").as_bytes()).map_err(fail)?;
    match request::read_line(&mut agent).map_err(fail)?.as_str() {
        "ok" => {}
        _ => return Err("the target does not offer this service".into()),
    }
    stream::handshake_timeout(&agent, false).map_err(fail)?;
    Ok(agent)
}
