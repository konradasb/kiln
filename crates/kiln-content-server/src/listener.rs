//! The socket that accepts the connections of VMs.

use std::io;
use std::num::NonZeroUsize;
use std::os::fd::{AsFd, OwnedFd};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::thread::{Builder, scope};
use std::time::Duration;

use kiln_unix_socket::{ListenError, SocketPath, listen_for_packets, send_with_files};
use rustix::event::PollFlags;
use rustix::io::Errno;
use rustix::net::{SocketFlags, accept_with};

use crate::connection_log::ConnectionLog;
use crate::error::Panicked;
use crate::process_limit::ProcessLimit;
use crate::signal::wait;
use crate::{Cancellation, ServerError};

/// The delay before another attempt to accept a connection, if the host lacks resources for it.
const PAUSE: Duration = Duration::from_millis(100);

/// The answer to a connection beyond the limit. It is valid in both protocols.
const REFUSAL: &str =
    r#"{"failed":{"message":"this process has too many connections to the server"}}"#;

/// The logged reason for the refusal of such a connection.
const TOO_MANY: &str = "its process has too many connections";

/// A socket at which Kiln finds a server. Its path is removed on drop.
#[derive(Debug)]
pub struct Listener {
    /// The path. It is dropped first, so that a new server never finds the path of a closed socket,
    /// which it would replace.
    _path: SocketPath,
    /// The non-blocking socket.
    socket: OwnedFd,
}

impl Listener {
    /// Creates a socket at a path. The abandoned socket of a killed process is replaced.
    ///
    /// Only the user of this process can connect. To serve VMs of another user, change the owner or
    /// the permissions of the file. A process that can replace the file controls the content of the
    /// VMs, so other users must not have write access to its directory.
    ///
    /// # Errors
    ///
    /// Fails if another process is listening on the socket, or a system call fails.
    pub fn new(path: impl AsRef<Path>) -> Result<Self, ListenError> {
        let (socket, path) = listen_for_packets(path.as_ref())?;
        Ok(Self {
            _path: path,
            socket,
        })
    }

    /// Waits for a connection. Returns `None` after the cancellation. Meanwhile, writes the omitted
    /// messages to the log when they are due.
    fn accept(&self, stop: &Cancellation, log: &ConnectionLog<'_>) -> io::Result<Option<OwnedFd>> {
        while !stop.is_cancelled() {
            log.write_due();
            let events = [
                (self.socket.as_fd(), PollFlags::IN),
                (stop.as_fd(), PollFlags::IN),
                (log.as_fd(), PollFlags::IN),
            ];
            wait(events, log.deadline())?;
            match accept_with(&self.socket, SocketFlags::CLOEXEC) {
                Ok(connection) => return Ok(Some(connection)),
                // The event was another one or the deadline, or the client has given up.
                Err(Errno::AGAIN | Errno::INTR | Errno::CONNABORTED) => {}
                Err(error @ (Errno::MFILE | Errno::NFILE | Errno::NOBUFS | Errno::NOMEM)) => {
                    log.not_accepted(&error);
                    let _ = stop.wait(PAUSE);
                }
                Err(error) => return Err(error.into()),
            }
        }
        Ok(None)
    }

    /// Runs `serve` in a new thread for each connection, until the cancellation. Then removes the
    /// socket, and waits for all connections to end. Logs the errors of the connections as failures
    /// to do `task`. Each process can have `limit` connections at the same time.
    pub(crate) fn serve_all(
        self,
        stop: &Cancellation,
        limit: NonZeroUsize,
        task: &str,
        serve: impl Fn(OwnedFd, &Cancellation) -> Result<(), ServerError> + Sync,
    ) -> io::Result<()> {
        let connections = stop.child()?;
        let limit = ProcessLimit::new(limit.get());
        let log = ConnectionLog::new(task)?;
        let handle = |socket, _admission| {
            // The panic of a callback ends only the connection that it belongs to.
            let served = catch_unwind(AssertUnwindSafe(|| serve(socket, &connections)));
            match served {
                Ok(Ok(())) => {}
                Ok(Err(error)) => log.failed(&error),
                Err(_) => log.failed(&Panicked),
            }
        };
        let result = scope(|scope| {
            let end = loop {
                let socket = match self.accept(stop, &log) {
                    Ok(Some(socket)) => socket,
                    Ok(None) => break Ok(()),
                    Err(error) => break Err(error),
                };
                let admission = match limit.admit(&socket) {
                    Ok(Some(admission)) => admission,
                    Ok(None) => {
                        // The buffer of a new connection has space for this message.
                        let _ = send_with_files(&socket, REFUSAL.as_bytes(), &[]);
                        log.refused(TOO_MANY);
                        continue;
                    }
                    Err(error) => {
                        log.failed(&error);
                        continue;
                    }
                };
                let thread = Builder::new().name("vm-connection".to_owned());
                if let Err(error) = thread.spawn_scoped(scope, || handle(socket, admission)) {
                    // This closes the connection.
                    log.failed(&error);
                }
            };
            connections.cancel();
            drop(self);
            end
        });
        // The last connections can fail during the shutdown.
        log.finish();
        result
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;
    use std::{env, process, thread};

    use kiln_disk_protocol::{KilnMessage as DiskRequest, ServerMessage as DiskMessage};
    use kiln_memory_protocol::ServerMessage as MemoryMessage;
    use kiln_message_socket::{MessageSocket, connect};

    use super::*;
    use crate::cancellation::CancelOnDrop;
    use crate::gate::LIMIT;

    #[test]
    fn a_process_cannot_have_too_many_connections() {
        let path = env::temp_dir().join(format!("kiln-listener-{}", process::id()));
        let listener = Listener::new(&path).unwrap();
        let stop = Cancellation::new().unwrap();
        let (sender, accepted) = channel();
        // Serves a connection until the client closes it.
        let serve = |socket: OwnedFd, _: &Cancellation| {
            sender.send(()).unwrap();
            wait([(socket.as_fd(), PollFlags::RDHUP)], None)?;
            Ok(())
        };
        let limit = NonZeroUsize::new(2).unwrap();
        thread::scope(|scope| {
            let serving = scope.spawn(|| listener.serve_all(&stop, limit, "test", serve));
            // If the test fails, this ends the server.
            let _end = CancelOnDrop(stop.clone());
            let connect = || connect(&path, LIMIT).unwrap();
            let (first, second) = (connect(), connect());
            for _ in 0..2 {
                accepted.recv_timeout(LIMIT).unwrap();
            }
            let refused = connect();
            // The server closes the connection after the message.
            wait([(refused.as_fd(), PollFlags::RDHUP)], None).unwrap();
            let mut refused = MessageSocket::<DiskRequest, DiskMessage>::new(refused);
            let (message, _) = refused.receive().unwrap().unwrap();
            let DiskMessage::Failed(failure) = message else {
                unreachable!("{message:?}");
            };
            assert!(failure.message.contains("too many"), "{failure:?}");
            assert!(refused.receive().is_err(), "the connection is open");
            drop(first);
            // The server counts the first connection until its thread has noticed the end.
            let third = loop {
                let third = connect();
                if accepted.recv_timeout(PAUSE).is_ok() {
                    break third;
                }
            };
            drop((second, third));
            stop.cancel();
            serving.join().unwrap().unwrap();
        });
    }

    #[test]
    fn the_refusal_is_valid_in_both_protocols() {
        let disk: DiskMessage = serde_json::from_str(REFUSAL).unwrap();
        let memory: MemoryMessage = serde_json::from_str(REFUSAL).unwrap();
        assert!(matches!(disk, DiskMessage::Failed(_)));
        assert!(matches!(memory, MemoryMessage::Failed(_)));
    }
}
