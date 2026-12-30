//! virtio-fs device for shared host directories.
//!
//! The device copies FUSE requests from the queues of the guest to the socket of a file server
//! (`kiln-file-server`), and the replies back. The VMM process itself never opens a shared file.
//! The server passes the open files of the guest to the device, which then reads and writes their
//! content without the server.
#![forbid(unsafe_code)]
#![cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod activity;
mod exchange;
mod open_files;
mod task;

use std::io;
use std::sync::Arc;

use kiln_confinement::ThreadKind;
use kiln_event_loop::Worker;
use kiln_file_server::{Connection, SavedFiles};
use kiln_units::ByteSize;
use kiln_unix_socket::GuestDescriptors;
use kiln_virtio::{Device, DeviceKind, Session, SessionRunner, read_registers};

use activity::ShareCounters;
use open_files::OpenFiles;
use task::ShareTask;

pub use activity::ShareActivity;

/// The size of the high-priority queue, which carries `FUSE_FORGET`, and of the request queue.
/// Linux limits a request to the queue size in pages, minus some descriptors for headers.
const QUEUE_SIZES: [u16; 2] = [512, 512];

/// The size of the tag in the configuration space, in bytes.
const TAG_SIZE: usize = 36;

/// The size of the configuration space in bytes: the tag and the number of request queues.
const REGISTERS_SIZE: usize = TAG_SIZE + 4;

/// A virtio-fs device for a host directory.
#[derive(Debug)]
pub struct SharedDirectory {
    /// The runner of the task that serves the queues.
    runner: SessionRunner,
    /// The connection to the file server.
    connection: Arc<Connection>,
    /// The counters for the metrics.
    counters: Arc<ShareCounters>,
    /// The file descriptors that open files of the guest can occupy.
    descriptors: GuestDescriptors,
    /// The configuration space.
    registers: [u8; REGISTERS_SIZE],
}

impl SharedDirectory {
    /// Starts a thread with this name for one device. It must serve no other device, because it
    /// waits for the storage of the host while it transfers the content of a file.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot create or confine a thread.
    pub fn start_worker(name: &str) -> io::Result<Worker> {
        // The device receives open files from the file server.
        Worker::start_as(ThreadKind::DeviceClient, name)
    }

    /// Returns a device whose queues this worker of [`Self::start_worker`] serves. The guest mounts
    /// the directory by its tag, which is truncated to 36 bytes, the size of its register. The open
    /// files of the guest can occupy `descriptors` of this process.
    #[must_use]
    pub fn new(
        worker: Arc<Worker>,
        tag: &str,
        connection: Connection,
        descriptors: GuestDescriptors,
    ) -> Self {
        let mut registers = [0; REGISTERS_SIZE];
        let (tag_register, request_queues) = registers.split_at_mut(TAG_SIZE);
        for (register, byte) in tag_register.iter_mut().zip(tag.bytes()) {
            *register = byte;
        }
        request_queues.copy_from_slice(&1_u32.to_le_bytes());
        Self {
            runner: SessionRunner::new(worker),
            connection: Arc::new(connection),
            counters: Arc::default(),
            descriptors,
            registers,
        }
    }

    /// Returns the activity since the creation of the device. This does not involve its worker.
    #[must_use]
    pub fn activity(&self) -> ShareActivity {
        self.counters.activity(self.connection.is_server_running())
    }

    /// Returns the state of the file server, with this maximum size of its nodes. The device must
    /// be stopped.
    ///
    /// # Errors
    ///
    /// Fails if the file server does not respond in time.
    pub fn save_files(&self, max_nodes_size: ByteSize) -> io::Result<SavedFiles> {
        self.connection.save(max_nodes_size)
    }

    /// Forks the file server for a fork of the VM, and returns the connection to the new server.
    /// The device must be stopped.
    ///
    /// # Errors
    ///
    /// Fails if the file server has exited, or the host refuses the fork.
    pub fn fork_server(&self) -> io::Result<Connection> {
        self.connection.fork_server()
    }
}

impl Device for SharedDirectory {
    fn kind(&self) -> DeviceKind {
        DeviceKind::FileSystem
    }

    fn queue_sizes(&self) -> &[u16] {
        &QUEUE_SIZES
    }

    fn read_configuration(&self, offset: u64, data: &mut [u8]) {
        read_registers(&self.registers, offset, data);
    }

    fn runner(&self) -> &SessionRunner {
        &self.runner
    }

    fn start(&self, session: Session) {
        let connection = Arc::clone(&self.connection);
        let counters = Arc::clone(&self.counters);
        let files = OpenFiles::new(self.descriptors);
        self.runner.start(session, |session, sources| {
            ShareTask::new(session, connection, files, counters, sources)
        });
    }
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests;
