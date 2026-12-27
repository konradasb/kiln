//! Connections of host programs to the vsock of the guest.

use std::os::unix::net::UnixStream;

use kiln_error_codes::ErrorCode;
use thiserror::Error;

use super::{Vm, VmState};

/// The reason why a host program cannot connect to the guest.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[non_exhaustive]
pub enum GuestConnectionError {
    /// The guest does not run any more.
    #[error("the VM is {0}, so no program in the guest can be reached")]
    Ended(VmState),
    /// The spec has no vsock device.
    #[error("the VM has no vsock device: its spec has no `vsock`")]
    NoVsock,
}

impl GuestConnectionError {
    /// Returns the error code.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Ended(_) => ErrorCode::StateNotAllowed,
            Self::NoVsock => ErrorCode::NoVsock,
        }
    }
}

impl Vm {
    /// Treats a connection as if its program had connected to the vsock socket of the VM. The
    /// program first receives `greeting`, and then requests a guest port. The connection must be
    /// non-blocking.
    ///
    /// # Errors
    ///
    /// Fails if the VM has stopped or has no vsock device.
    pub fn connect_to_guest(
        &self,
        program: UnixStream,
        greeting: &[u8],
    ) -> Result<(), GuestConnectionError> {
        let state = self.state();
        if state == VmState::Stopped {
            return Err(GuestConnectionError::Ended(state));
        }
        let parts = self.parts().ok_or(GuestConnectionError::Ended(state))?;
        let vsock = parts.io_devices().vsock.as_ref();
        let vsock = vsock.ok_or(GuestConnectionError::NoVsock)?;
        vsock.add_host_program(program, greeting);
        Ok(())
    }
}
