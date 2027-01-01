//! The vsock server.

use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use kiln_agent_protocol::{FromGuest, PORT, Reason, Refusal};
use vsock::{VMADDR_CID_ANY, VMADDR_CID_HOST, VsockListener, VsockStream};

use crate::init::clients::Entrance;
use crate::{open_files, service};

/// The maximum number of simultaneous connections. Each has a thread, and possibly a process.
const MAX_CONNECTIONS: usize = 256;

/// The delay after a failed `accept`, for example if memory is exhausted.
const PAUSE: Duration = Duration::from_millis(100);

/// The properties of a guest that affect the requests of the host.
#[derive(Debug, Default)]
pub(crate) struct Services {
    /// The environment variables of all commands, in addition to those that the agent sets.
    pub(crate) environment: BTreeMap<String, String>,
    /// The entrance for clients of the program, if the guest is from a container image.
    pub(crate) clients: Option<Entrance>,
}

/// Runs the agent as a service of the guest. Returns only after an error.
pub(crate) fn run() -> io::Error {
    open_files::raise();
    match listen() {
        Ok(listener) => serve(&listener, Services::default()),
        Err(error) => error,
    }
}

/// Listens for connections from the host.
pub(crate) fn listen() -> io::Result<VsockListener> {
    VsockListener::bind_with_cid_port(VMADDR_CID_ANY, PORT).map_err(|error| {
        let message = format!("cannot listen on vsock port {PORT}: {error}");
        io::Error::new(error.kind(), message)
    })
}

/// Accepts connections from the host. Does not return.
pub(crate) fn serve(listener: &VsockListener, services: Services) -> ! {
    crate::processors::start_activation();
    #[cfg(target_arch = "aarch64")]
    crate::clock::start_correction();
    // The reference count is the number of connections plus one.
    let services = Arc::new(services);
    loop {
        match listener.accept() {
            // Guest programs can connect too, and must not gain root privileges through the agent.
            Ok((_, address)) if address.cid() != VMADDR_CID_HOST => {}
            Ok((stream, _)) if Arc::strong_count(&services) > MAX_CONNECTIONS => refuse(&stream),
            Ok((stream, _)) => {
                let services = Arc::clone(&services);
                let started = thread::Builder::new().spawn(move || {
                    let file = into_file(&stream);
                    if let Err(error) = file.and_then(|file| service::serve(&file, &services)) {
                        eprintln!("kiln-agent: a connection failed: {error}");
                    }
                });
                if let Err(error) = started {
                    eprintln!("kiln-agent: cannot start a thread for a connection: {error}");
                }
            }
            Err(error) => {
                eprintln!("kiln-agent: cannot accept a connection: {error}");
                thread::sleep(PAUSE);
            }
        }
    }
}

/// Tells the host that there are too many connections, and closes this one.
fn refuse(stream: &VsockStream) {
    let message = format!("the guest agent already serves {MAX_CONNECTIONS} connections");
    let refusal = FromGuest::Refused(Refusal {
        reason: Reason::Failed,
        message,
    });
    // The write cannot block, because nothing was sent before.
    let sent = into_file(stream).map(|file| refusal.write(&mut &file));
    if let Ok(Err(error)) | Err(error) = sent.map(|sent| sent.map_err(io::Error::other)) {
        eprintln!("kiln-agent: cannot refuse a connection: {error}");
    }
}

/// Converts a connection to a file, so that the other modules are independent of vsock.
fn into_file(stream: &VsockStream) -> io::Result<File> {
    let file: OwnedFd = stream.as_fd().try_clone_to_owned()?;
    Ok(File::from(file))
}
