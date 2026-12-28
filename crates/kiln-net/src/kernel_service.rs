//! The service of a queue pair by the host kernel, with vhost-net.
//!
//! The task of the pair passes its queues to the kernel, and from then on only waits. It takes them
//! back when Kiln has to serve the pair itself:
//!
//! - **Written pages.** Kiln must know which pages its devices write while it copies the memory of
//!   a running guest, and the kernel does not report them. The control thread therefore withdraws
//!   the permission for the kernel service first.
//! - **Missing memory.** The memory of a restored guest can arrive late, or be lost. Only Kiln can
//!   check for a loss before it sends a frame.
//!
//! The kernel stops within the call that withdraws the permission. The task continues later at the
//! positions that the kernel has reached, so nobody serves the queues in the meantime. This is
//! safe, because the guest does not depend on the time of an answer.
//!
//! The kernel can refuse to stop. It may then still access the queues and the guest memory, so the
//! task breaks the device off, and the control thread must not rely on the content of the memory.

use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use kiln_vhost::{PairPositions, ServedQueue, StartError, VhostNet};
use kiln_virtio::ActiveQueue;
use vmm_sys_util::eventfd::{EFD_CLOEXEC, EFD_NONBLOCK, EventFd};

use crate::link::LinkQueue;

/// The kernel service for a queue pair.
#[derive(Debug)]
pub(crate) struct KernelService {
    /// The connection to the kernel.
    vhost: VhostNet,
    /// Signalled by the kernel when the driver violates the protocol.
    errors: Arc<EventFd>,
    /// The state, which the task and the control thread change.
    state: Mutex<ServiceState>,
}

/// The state of a [`KernelService`].
#[derive(Debug)]
struct ServiceState {
    /// Whether the kernel may serve the pair.
    permission: Permission,
    /// The side that serves the pair.
    server: Server,
}

/// Whether the kernel may serve a pair.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Permission {
    /// The kernel may start.
    Granted,
    /// The kernel must not access the queues.
    Withdrawn,
}

/// The side that serves a pair.
#[derive(Debug)]
enum Server {
    /// The task.
    Task,
    /// The kernel, or possibly the kernel after a failed stop.
    Kernel,
    /// Neither. The kernel has stopped at these positions, and the task does not know this yet.
    /// After an error, the kernel may still serve the pair.
    Nobody(io::Result<PairPositions>),
}

impl KernelService {
    /// Returns the service for a pair, which the task serves at first.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot create an event.
    pub(crate) fn new(vhost: VhostNet) -> io::Result<Self> {
        Ok(Self {
            vhost,
            errors: Arc::new(EventFd::new(EFD_NONBLOCK | EFD_CLOEXEC)?),
            state: Mutex::new(ServiceState {
                permission: Permission::Granted,
                server: Server::Task,
            }),
        })
    }

    /// Returns the event for a protocol violation of the driver.
    pub(crate) fn errors(&self) -> &Arc<EventFd> {
        &self.errors
    }

    /// Returns whether the kernel has reported a protocol violation since the last call.
    pub(crate) fn has_failed(&self) -> bool {
        self.errors.read().is_ok()
    }

    /// Returns whether the kernel may serve the pair.
    pub(crate) fn is_permitted(&self) -> bool {
        self.lock().permission == Permission::Granted
    }

    /// Passes the queues to the kernel, unless the permission has just been withdrawn. Returns
    /// whether the kernel serves them.
    ///
    /// # Errors
    ///
    /// Fails if an interrupt of the queues has no event, or if the kernel refuses the queues. After
    /// [`StartError::NotReturned`], the task must not serve the queues. After
    /// [`StartError::Returned`], it must continue at the positions in the error.
    pub(crate) fn start(
        &self,
        features: u64,
        receive: &ActiveQueue,
        transmit: &ActiveQueue,
        link: &LinkQueue,
    ) -> Result<bool, StartError> {
        let mut state = self.lock();
        if state.permission == Permission::Withdrawn {
            return Ok(false);
        }
        let receive_event = receive.interrupt_event()?;
        let transmit_event = transmit.interrupt_event()?;
        let receive = ServedQueue {
            queue: &receive.queue,
            notifications: &receive.notifications,
            interrupt: receive_event.as_deref(),
        };
        let transmit = ServedQueue {
            queue: &transmit.queue,
            notifications: &transmit.notifications,
            interrupt: transmit_event.as_deref(),
        };
        // An error of the previous session is no longer relevant.
        self.has_failed();
        let tap = link.file();
        let started = self
            .vhost
            .start(features, receive, transmit, tap, &self.errors);
        if matches!(started, Ok(()) | Err(StartError::NotReturned { .. })) {
            state.server = Server::Kernel;
        }
        started.map(|()| true)
    }

    /// Ensures that the kernel does not serve the queues of a previous session, which it kept after
    /// an error. No task may serve the pair.
    ///
    /// # Errors
    ///
    /// Fails if the kernel still does not return them.
    pub(crate) fn release(&self) -> io::Result<()> {
        let mut state = self.lock();
        if matches!(state.server, Server::Kernel | Server::Nobody(Err(_))) {
            self.vhost.release()?;
        }
        state.server = Server::Task;
        Ok(())
    }

    /// Stops the kernel, if it serves the pair. The task learns the positions from
    /// [`Self::take_back`].
    pub(crate) fn stop(&self) {
        // The task also learns of an error there.
        let _ = self.stop_kernel(&mut self.lock());
    }

    /// Withdraws the permission, and stops the kernel. After this call, the kernel does not access
    /// the guest memory.
    ///
    /// # Errors
    ///
    /// Fails if the kernel refuses to stop. It may then still access the guest memory.
    pub(crate) fn withdraw(&self) -> io::Result<()> {
        let mut state = self.lock();
        state.permission = Permission::Withdrawn;
        self.stop_kernel(&mut state)
    }

    /// Tells the kernel which files are attached to the guest memory now.
    ///
    /// # Errors
    ///
    /// Fails if the kernel refuses the request. It may then still access the previous files.
    pub(crate) fn update_memory(&self) -> io::Result<()> {
        self.vhost.update_memory()
    }

    /// Permits the kernel service again. The task must then be woken up.
    pub(crate) fn permit(&self) {
        self.lock().permission = Permission::Granted;
    }

    /// Returns the positions at which the task must continue, if the kernel has stopped since the
    /// last call. After an error, the kernel may still serve the pair, so the task must not.
    pub(crate) fn take_back(&self) -> Option<io::Result<PairPositions>> {
        let mut state = self.lock();
        match std::mem::replace(&mut state.server, Server::Task) {
            Server::Nobody(positions) => {
                if positions.is_err() {
                    state.server = Server::Kernel;
                }
                Some(positions)
            }
            server => {
                state.server = server;
                None
            }
        }
    }

    /// Stops the kernel, if it serves the pair. Repeats an attempt that has failed.
    fn stop_kernel(&self, state: &mut ServiceState) -> io::Result<()> {
        if matches!(state.server, Server::Kernel | Server::Nobody(Err(_))) {
            state.server = Server::Nobody(self.vhost.stop());
        }
        match &state.server {
            // The task needs the error too.
            Server::Nobody(Err(error)) => Err(io::Error::new(error.kind(), error.to_string())),
            _ => Ok(()),
        }
    }

    /// Locks the state.
    fn lock(&self) -> MutexGuard<'_, ServiceState> {
        // Every update is a single assignment, so the state is valid even after a panic.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a service with a kernel that refuses all requests.
    fn refusing(server: Server) -> KernelService {
        let service = KernelService::new(VhostNet::refusing().unwrap()).unwrap();
        service.lock().server = server;
        service
    }

    #[test]
    fn everyone_learns_that_the_kernel_does_not_stop() {
        let service = refusing(Server::Kernel);
        service.withdraw().unwrap_err();
        assert!(!service.is_permitted());
        // The first caller does not hide the error from others.
        service.withdraw().unwrap_err();
        assert!(matches!(service.take_back(), Some(Err(_))));
        assert!(service.take_back().is_none());
        service.withdraw().unwrap_err();
        service.release().unwrap_err();
    }

    #[test]
    fn a_kernel_that_does_not_serve_the_pair_needs_no_stop() {
        let service = refusing(Server::Task);
        service.withdraw().unwrap();
        service.release().unwrap();
        assert!(service.take_back().is_none());
    }
}
