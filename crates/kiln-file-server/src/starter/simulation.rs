//! A starter without processes, for tests and the fuzz target.

use std::cell::RefCell;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::rc::Rc;

use kiln_fork::SharedOpenFiles;
use rustix::event::Timespec;

use super::{Request, Starter, check_directory};

/// The far ends of the descriptors of all processes, from the oldest to the newest.
type Processes = Rc<RefCell<Vec<UnixStream>>>;

/// A starter in this process. It validates each request like the real one, and then only records
/// the server.
pub struct SimulatedStarter {
    /// The starter.
    pub(super) starter: Starter<Start>,
    /// The servers that run. Dropping one simulates its exit.
    processes: Processes,
}

/// A simulation of [`start_server`](super::start_server).
type Start = Box<dyn Fn(&Request) -> io::Result<Option<OwnedFd>>>;

impl SimulatedStarter {
    /// Returns a starter that divides this number of open files, with the socket of the first VM.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot create a socket.
    pub fn new(open_files: usize) -> io::Result<(Self, UnixStream)> {
        let (client, socket) = UnixStream::pair()?;
        let processes = Processes::default();
        let running = Rc::clone(&processes);
        let start: Start = Box::new(move |request| {
            check_directory(&request.directory, request.access)?;
            let (near, far) = UnixStream::pair()?;
            running.borrow_mut().push(far);
            Ok(Some(near.into()))
        });
        let starter = Starter::new(socket, None, SharedOpenFiles::new(open_files), start);
        Ok((Self { starter, processes }, client))
    }

    /// Handles all messages of VMs and all exits of servers.
    ///
    /// # Errors
    ///
    /// Fails like the real starter, which then exits.
    pub fn serve(&mut self) -> io::Result<()> {
        while self
            .starter
            .wait(Some(&Timespec::default()))?
            .contains(&true)
        {
            self.starter.serve_once()?;
        }
        Ok(())
    }

    /// Returns the number of connected VMs.
    #[must_use]
    pub fn connection_count(&self) -> usize {
        self.starter.clients.len()
    }

    /// Returns the number of servers that the starter counts.
    #[must_use]
    pub fn server_count(&self) -> usize {
        self.starter.servers.len()
    }

    /// Simulates the exit of the oldest server.
    pub fn end_server(&self) {
        let mut processes = self.processes.borrow_mut();
        if !processes.is_empty() {
            processes.remove(0);
        }
    }
}
