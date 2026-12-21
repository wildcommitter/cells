//! Make a restricted Wayland socket for one qube, then become the given command.
//! The socket works for as long as that command runs.
//!
//! The socket is registered through security-context-v1, so the compositor
//! itself withholds privileged protocols from everything connecting to it.
//! This is not yet the filtering proxy: titles and app_ids are not rewritten.
use std::{
    env,
    io::pipe,
    os::{
        fd::AsFd,
        unix::{net::UnixListener, process::CommandExt},
    },
    process::{exit, Command},
};

use rustix::io::{fcntl_setfd, FdFlags};
use wayland_client::{
    delegate_noop,
    globals::{registry_queue_init, GlobalListContents},
    protocol::wl_registry,
    Connection, Dispatch, QueueHandle,
};
use wayland_protocols::wp::security_context::v1::client::{
    wp_security_context_manager_v1::WpSecurityContextManagerV1,
    wp_security_context_v1::WpSecurityContextV1,
};

struct State;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
delegate_noop!(State: WpSecurityContextManagerV1);
delegate_noop!(State: WpSecurityContextV1);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    let [socket, qube, command, rest @ ..] = args.as_slice() else {
        eprintln!("usage: cells-wlctx SOCKET QUBE COMMAND [ARG]...");
        exit(2);
    };

    let connection = Connection::connect_to_env()?;
    let (globals, mut queue) = registry_queue_init::<State>(&connection)?;
    let handle = queue.handle();
    // Fail closed: without the protocol there is no restricted socket to offer.
    let manager: WpSecurityContextManagerV1 = globals.bind(&handle, 1..=1, ())?;

    let listener = UnixListener::bind(socket)?;
    // The compositor accepts clients until the write end closes. The command inherits it.
    let (closed, keep_open) = pipe()?;
    let context = manager.create_listener(listener.as_fd(), closed.as_fd(), &handle, ());
    context.set_sandbox_engine("cells".into());
    context.set_app_id(format!("cells.{qube}"));
    context.set_instance_id(qube.clone());
    context.commit();
    context.destroy();
    queue.roundtrip(&mut State)?;

    fcntl_setfd(&keep_open, FdFlags::empty())?;
    // exec closes everything else, including our privileged connection.
    Err(Command::new(command).args(rest).exec().into())
}
