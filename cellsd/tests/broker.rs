//! Calls through the real broker, with a fake agent in place of the target qube.
use std::{
    io::{Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    sync::Mutex,
    thread,
};

use cells::{broker, policy::Policy, request};

struct Fake {
    policy: &'static str,
    answer: bool,
    log: Mutex<Vec<String>>,
    asked: Mutex<Vec<String>>,
}

impl broker::Host for &Fake {
    fn name_of(&self, cid: u32) -> Option<String> {
        (cid == 1010).then(|| "work".into())
    }
    fn policy(&self) -> Result<Policy, String> {
        Policy::parse(self.policy)
    }
    fn ask(&self, service: &str, source: &str, target: &str) -> bool {
        self.asked.lock().unwrap().push(format!("{service} {source} {target}"));
        self.answer
    }
    /// An agent that answers with what it was asked and then what it received.
    fn connect(&self, _source: &str, target: &str) -> Result<(String, UnixStream), String> {
        let (ours, mut agent) = UnixStream::pair().unwrap();
        thread::spawn(move || {
            let line = request::read_line(&mut agent).unwrap();
            agent.write_all(b"ok\n").unwrap();
            let mut data = Vec::new();
            agent.read_to_end(&mut data).unwrap();
            agent.write_all(format!("[{line}] ").as_bytes()).unwrap();
            agent.write_all(&data).unwrap();
        });
        Ok((target.into(), ours))
    }
    fn done(&self, target: &str) {
        self.log.lock().unwrap().push(format!("done {target}"));
    }
    fn log(&self, line: &str) {
        self.log.lock().unwrap().push(line.into());
    }
}

fn call(policy: &'static str, answer: bool, cid: u32, request: &[u8]) -> (String, Fake) {
    let fake = Fake { policy, answer, log: Mutex::default(), asked: Mutex::default() };
    let (mut guest, host) = UnixStream::pair().unwrap();
    let reply = thread::scope(|s| {
        s.spawn(|| broker::handle(&&fake, cid, host));
        let _ = guest.write_all(request);
        let _ = guest.shutdown(Shutdown::Write);
        let mut reply = String::new();
        let _ = guest.read_to_string(&mut reply);
        reply
    });
    (reply, fake)
}

#[test]
fn an_allowed_call_carries_data_both_ways() {
    let (reply, fake) = call("cells.Echo work personal allow", false, 1010, b"call cells.Echo personal\nhello");
    assert_eq!(reply, "ok\n[serve cells.Echo work] hello");
    assert!(fake.asked.lock().unwrap().is_empty());
    assert_eq!(fake.log.lock().unwrap().iter().filter(|l| *l == "done personal").count(), 1);
}

#[test]
fn the_target_sees_the_real_source() {
    // The guest cannot name itself: an extra word is a bad request.
    let (reply, _) = call("* @anyvm @anyvm allow", true, 1010, b"call cells.Echo personal bank\n");
    assert_eq!(reply, "denied\n");
}

#[test]
fn ask_follows_the_answer() {
    let rule = "cells.Echo work personal ask";
    assert_eq!(call(rule, false, 1010, b"call cells.Echo personal\n").0, "denied\n");
    let (reply, fake) = call(rule, true, 1010, b"call cells.Echo personal\n");
    assert!(reply.starts_with("ok\n"));
    assert_eq!(*fake.asked.lock().unwrap(), ["cells.Echo work personal"]);
}

#[test]
fn refusals_look_the_same_to_the_guest() {
    for (policy, request) in [
        ("", &b"call cells.Echo personal\n"[..]),
        ("* @anyvm @anyvm alow", b"call cells.Echo personal\n"),
        ("* @anyvm @anyvm allow", b"call cells.Echo host\n"),
        ("* @anyvm @anyvm allow", b"call ../x personal\n"),
        ("* @anyvm @anyvm allow", b"\x00\xff\n"),
    ] {
        assert_eq!(call(policy, true, 1010, request).0, "denied\n");
    }
    assert_eq!(call("* @anyvm @anyvm allow", true, 4242, b"call cells.Echo personal\n").0, "", "unknown CID");
}
