//! virtio-vsock device, with Unix sockets on the host.
//!
//! The guest uses `AF_VSOCK`, and programs on the host use Unix sockets:
//!
//! - A host program connects to the socket of the device, and requests a guest port (see
//!   [`Vsock`]).
//! - The guest connects to a host port. The settings map this port to the socket of a host
//!   program. All other ports are closed.
//! - The init process of the guest can report an exit code (see [`FIRST_EXIT_PORT`]).
//!
//! Connections survive a pause of the VM. A restored guest receives an event that its connections
//! do not exist any more, and reads its CID again. A clone can therefore have another CID.
#![forbid(unsafe_code)]
#![cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod activity;
mod arrivals;
mod connection;
mod connections;
mod exit_report;
mod greeting;
mod packet;
mod socket;
mod task;

use std::collections::BTreeMap;
use std::io;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use activity::VsockCounters;
use arrivals::Arrivals;
use kiln_event_loop::Worker;
use kiln_unix_socket::{GuestDescriptors, SocketPath};
use kiln_virtio::{Device, DeviceKind, Session, SessionOrigin, SessionRunner, read_registers};
use thiserror::Error;
use zerocopy::IntoBytes;

pub use activity::VsockActivity;
pub use exit_report::FIRST_EXIT_PORT;
pub use kiln_unix_socket::{ListenError, UnboundSocket};
pub use socket::VsockSocket;
use task::{HostSide, VsockTask};

/// The number of descriptors per queue.
const QUEUE_SIZE: u16 = 256;

/// The context ID (CID) of a guest, which is its vsock address.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GuestCid(u32);

/// Error for a number that is not a valid guest CID.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[error("{0} is not a valid guest CID: valid CIDs are 3 to 4294967294")]
pub struct InvalidGuestCid(u32);

impl GuestCid {
    /// Creates a CID. The numbers below 3 are reserved, and the highest number is a wildcard.
    ///
    /// # Errors
    ///
    /// Fails if the number is not valid for a guest.
    pub fn new(number: u32) -> Result<Self, InvalidGuestCid> {
        if (3..u32::MAX).contains(&number) {
            Ok(Self(number))
        } else {
            Err(InvalidGuestCid(number))
        }
    }

    /// Returns the number.
    #[must_use]
    pub fn number(self) -> u32 {
        self.0
    }
}

/// The settings of the device.
#[derive(Clone, Debug)]
pub struct VsockSettings {
    /// The CID of the guest.
    pub guest_cid: GuestCid,
    /// The Unix sockets of host programs to which the guest can connect, by host port. A socket
    /// does not have to exist before the guest connects.
    pub host_ports: BTreeMap<u32, PathBuf>,
    /// The file descriptors that connections can occupy.
    pub descriptors: GuestDescriptors,
}

/// The vsock device.
///
/// A host program connects to the [`VsockSocket`], and sends the line `connect <port>`. The reply
/// is also a line:
///
/// - `connected`: all further data is exchanged with the guest.
/// - `refused <reason>`: the connection is closed. The reason is `port-closed` if no program in
///   the guest listens on the port, `invalid-request`, or `too-many-connections`.
///
/// The reply is delayed until the driver in the guest is active.
#[derive(Debug)]
pub struct Vsock {
    /// Runs the task that serves the queues.
    runner: SessionRunner,
    /// The state that is independent of a session.
    host_side: Arc<HostSide>,
    /// The path of the socket, if the device must remove it.
    _path: Option<SocketPath>,
}

impl Vsock {
    /// Creates a device that `worker` serves. Host programs connect to `socket`.
    ///
    /// # Errors
    ///
    /// Fails if this process has reached its limit of open files.
    pub fn new(
        worker: Arc<Worker>,
        socket: VsockSocket,
        settings: VsockSettings,
    ) -> io::Result<Self> {
        Ok(Self {
            runner: SessionRunner::new(worker),
            host_side: Arc::new(HostSide {
                settings,
                listener: socket.listener,
                arrivals: Arrivals::new()?,
                connections: Mutex::new(None),
                counters: Arc::new(VsockCounters::default()),
            }),
            _path: socket.path,
        })
    }

    /// Treats a connection as if its host program had connected to the [`VsockSocket`]. The program
    /// first receives `greeting`. The connection must be non-blocking.
    pub fn add_host_program(&self, stream: UnixStream, greeting: &[u8]) {
        self.host_side.arrivals.add(stream, greeting);
    }

    /// Returns the counters of the device.
    #[must_use]
    pub fn activity(&self) -> VsockActivity {
        self.host_side.counters.activity()
    }

    /// Returns the exit code that the init process of the guest has reported since the boot, if
    /// any. See [`FIRST_EXIT_PORT`].
    #[must_use]
    pub fn reported_exit_code(&self) -> Option<u8> {
        self.host_side.counters.exit_report.exit_code()
    }

    /// Discards the reported exit code. This method must be called before each boot, because a
    /// guest can power off before its driver starts the device.
    pub fn forget_exit_code(&self) {
        self.host_side.counters.exit_report.clear();
    }
}

impl Device for Vsock {
    fn kind(&self) -> DeviceKind {
        DeviceKind::Vsock
    }

    fn features(&self) -> u64 {
        // Without feature bits, the device supports only stream sockets.
        0
    }

    fn queue_sizes(&self) -> &[u16] {
        &[QUEUE_SIZE; 3]
    }

    fn read_configuration(&self, offset: u64, data: &mut [u8]) {
        let guest_cid = u64::from(self.host_side.settings.guest_cid.0);
        read_registers(guest_cid.as_bytes(), offset, data);
    }

    fn runner(&self) -> &SessionRunner {
        &self.runner
    }

    fn start(&self, session: Session) -> io::Result<()> {
        // The report must survive a reset of the device, because Linux resets all virtio devices
        // before it powers the machine off. The driver starts the device again in the next boot.
        if session.origin == SessionOrigin::NewDriver {
            self.host_side.counters.exit_report.clear();
        }
        let host_side = Arc::clone(&self.host_side);
        self.runner.start(session, |session, sources| {
            VsockTask::new(session, host_side, sources)
        })
    }

    fn forget_driver(&self) {
        // This closes the sockets, so the host programs detect the end of their connections.
        drop(self.host_side.take_connections());
        self.host_side.counters.connections.set(0);
    }
}

#[cfg(test)]
mod tests;
