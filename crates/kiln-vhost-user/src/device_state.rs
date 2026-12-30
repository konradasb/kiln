//! The transfer of the state of a back end, for snapshots and migrations.
//!
//! The state is a sequence of bytes that only the back end understands. It passes through a pair of
//! connected sockets, which behaves like a pipe: the sender closes its end after the last byte. The
//! receiver then processes the state, and the front end asks for the result.
//!
//! Both sides may only transfer the state while the back end serves no queue. The thread that
//! transfers it also controls the VM, so the size and the duration are limited.

use std::io::Read;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::time::Instant;

use kiln_units::ByteSize;
use kiln_unix_socket::is_temporary;
use rustix::event::{PollFd, PollFlags};
use zerocopy::IntoBytes;

use crate::BackEndError;
use crate::back_end::{BackEnd, number};
use crate::connection::{name, send, socket_pair, wait};
use crate::message::{Direction, Request, StateTransfer, protocol};

/// The error for a back end that cannot save and load its state.
pub(crate) const NO_STATE_TRANSFER: BackEndError = BackEndError::Unsupported {
    what: "the transfer of its state (`VHOST_USER_PROTOCOL_F_DEVICE_STATE`)",
};

/// The bits of the reply to [`Request::StateTransfer`] that contain an error.
const ERROR_BITS: u64 = 0xff;

/// The bit of the reply to [`Request::StateTransfer`] that states that the reply has no file.
const HAS_NO_FILE: u64 = 1 << 8;

/// The maximum number of bytes that are received at once.
const PART_SIZE: usize = 1 << 16;

impl BackEnd {
    /// Returns whether the back end can save and load its state.
    pub(crate) fn can_transfer_state(&self) -> bool {
        self.protocol_features & protocol::DEVICE_STATE != 0
    }

    /// Returns the state of the back end, which must not serve a queue.
    ///
    /// # Errors
    ///
    /// Fails if the back end cannot save its state, if the state is larger than `max_size`, or at
    /// the deadline.
    pub(crate) fn save_state(
        &mut self,
        max_size: ByteSize,
        deadline: Instant,
    ) -> Result<Vec<u8>, BackEndError> {
        let source = self.begin_transfer(Direction::Save)?;
        let state = read_state(&source, max_size, deadline)?;
        self.check_transfer()?;
        Ok(state)
    }

    /// Replaces the state of the back end, which must not serve a queue. The state is that of
    /// another back end for the same device.
    ///
    /// # Errors
    ///
    /// Fails if the back end cannot use the state, or at the deadline.
    pub(crate) fn load_state(
        &mut self,
        state: &[u8],
        deadline: Instant,
    ) -> Result<(), BackEndError> {
        let target = self.begin_transfer(Direction::Load)?;
        send(&target, state, &[], deadline, name(Request::StateTransfer))?;
        // The back end reads until the end of the connection.
        drop(target);
        self.check_transfer()
    }

    /// Starts a transfer, and returns the socket for the state.
    fn begin_transfer(&mut self, direction: Direction) -> Result<UnixStream, BackEndError> {
        if !self.can_transfer_state() {
            return Err(NO_STATE_TRANSFER);
        }
        let (own, other) = socket_pair().map_err(BackEndError::Host)?;
        let request = Request::StateTransfer;
        let parameters = StateTransfer::new(direction);
        let files = [other.as_fd()];
        let reply = self
            .connection
            .exchange(request, parameters.as_bytes(), &files)?;
        let result = number(&reply.payload)?;
        if result & ERROR_BITS != 0 {
            return Err(BackEndError::Rejected {
                request: name(request),
            });
        }
        if result & HAS_NO_FILE == 0 {
            // An operation on an unknown file could block this process without a limit.
            return Err(BackEndError::StateTransfer {
                problem: "the back end requires the use of a file of its own",
            });
        }
        Ok(own)
    }

    /// Waits until the back end has processed the state, and checks the result.
    fn check_transfer(&mut self) -> Result<(), BackEndError> {
        let request = Request::StateCheck;
        match number(&self.connection.ask(request, &[])?)? {
            0 => Ok(()),
            _ => Err(BackEndError::Rejected {
                request: name(request),
            }),
        }
    }
}

/// Receives a state until the end of the connection.
fn read_state(
    mut source: &UnixStream,
    max_size: ByteSize,
    deadline: Instant,
) -> Result<Vec<u8>, BackEndError> {
    let mut state = Vec::new();
    let mut part = vec![0; PART_SIZE];
    // The check in each round also limits the time for a state that arrives byte by byte.
    while Instant::now() < deadline {
        match source.read(&mut part) {
            Ok(0) => return Ok(state),
            Ok(count) => {
                state.extend_from_slice(part.get(..count).unwrap_or_default());
                if state.len() > max_size.as_usize() {
                    return Err(BackEndError::StateTransfer {
                        problem: "it exceeds the maximum size",
                    });
                }
            }
            Err(error) if is_temporary(&error) => {
                wait(&mut [PollFd::new(source, PollFlags::IN)], deadline)
                    .map_err(BackEndError::Connection)?;
            }
            Err(error) => return Err(BackEndError::Connection(error)),
        }
    }
    Err(BackEndError::StateTransfer {
        problem: "the back end did not send all of it in time",
    })
}
