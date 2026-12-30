//! The pager thread, which loads the missing memory of a restored guest on access.
//!
//! Every user of the guest memory may wait for this thread: vCPUs, workers, the thread that writes
//! a snapshot, and KVM itself. The pager therefore waits for none of them, and the time of its end
//! is important:
//!
//! - **While the snapshot is readable, the pager outlives the devices.** A device may access a page
//!   that has never been read before, and must not find zeros there.
//! - **After a read error, the memory stays inaccessible as long as a vCPU may run.** The guest
//!   therefore never reads incorrect data. The pager then releases the memory. Otherwise the
//!   devices and KVM would wait forever, and so would the thread that brings them to rest. This
//!   includes interrupted vCPUs: KVM writes to the guest memory before it enters the guest, and a
//!   signal does not end such a wait.
//!
//! The control thread can also end the wait for a memory server that does not respond
//! ([`Pager::give_up`]), because a VM that is to halt no longer needs the memory. This counts as a
//! loss too.
//!
//! Before the vCPUs run again, the pager is notified, and only then is the memory checked for a
//! loss. The pager, in turn, first declares the loss, and only then checks whether the vCPUs may
//! run. Therefore, either the vCPUs do not run, or the pager does not release the memory.

use std::io;
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::sync::mpsc::channel;
use std::thread::JoinHandle;
use std::time::Duration;

use kiln_confinement::{Confinement, ThreadKind};
use kiln_memory::{GuestMemory, MemoryError};
use kiln_paging::Progress;
use kiln_thread::thread;
use rustix::event::{EventfdFlags, PollFd, PollFlags, Timespec, eventfd, poll};
use rustix::io::retry_on_intr;
use thiserror::Error;

use super::MachineError;
use super::restored_memory::MissingMemory;
use crate::MachineEvent;
use crate::events::EventSender;

/// The time limit for the stop of a guest whose memory cannot be read. The process can thus end
/// even if nothing stops the guest.
const FAILURE_PATIENCE: Duration = Duration::from_secs(10);

/// The VM had to halt while a part of its memory was missing.
#[derive(Debug, Error)]
#[error("the VM had to halt before the memory server provided all memory")]
struct NotAwaited;

/// The handle of the pager thread. The thread ends when this handle is dropped, or when all memory
/// has been loaded.
pub(super) struct Pager {
    /// The signals to the thread.
    signals: Arc<Signals>,
    /// The time limit of an access to missing memory.
    timeout: Duration,
    /// The thread, until it is joined.
    thread: Option<JoinHandle<()>>,
}

/// The signals to the pager thread.
struct Signals {
    /// Readable while no vCPU is running.
    guest_halted: OwnedFd,
    /// Readable when nothing uses the memory any more.
    memory_unused: OwnedFd,
}

impl Pager {
    /// Starts the thread for a paused guest. `events` receives an event when all memory has been
    /// loaded, or when some of it cannot be read.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot create or confine the thread, or if this process has reached its
    /// limit of open files.
    pub(super) fn start(memory: MissingMemory, events: EventSender) -> Result<Self, MachineError> {
        let signal = |value| {
            eventfd(value, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK).map_err(|error| {
                MachineError::exhausted("to create an event file descriptor")(error.into())
            })
        };
        let signals = Arc::new(Signals {
            guest_halted: signal(1)?,
            memory_unused: signal(0)?,
        });
        let (sender, is_confined) = channel();
        let of_thread = Arc::clone(&signals);
        let timeout = memory.timeout();
        let thread = thread("pager").spawn(move || {
            let confined = confine(&memory);
            let can_run = confined.is_ok();
            // There is no receiver if the creation of the machine has failed.
            let _ = sender.send(confined);
            if can_run {
                run(memory, &of_thread, &events);
            }
        });
        let pager = Self {
            signals,
            timeout,
            thread: Some(thread.map_err(MachineError::exhausted("to start a thread"))?),
        };
        let has_ended = |_| {
            let source = io::Error::other("the pager thread has ended");
            MachineError::exhausted("to load the guest memory")(source)
        };
        is_confined.recv().map_err(has_ended)??;
        Ok(pager)
    }

    /// Returns the time limit of an access to missing memory.
    pub(super) fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Reports that no vCPU is running, and that none will run before [`Self::guest_will_run`].
    /// After a loss of memory, all remaining users of the memory may read zeros.
    pub(super) fn guest_has_halted(&self) {
        raise(&self.signals.guest_halted);
    }

    /// Declares the missing part of `memory` as lost, and ends the thread, which releases it. No
    /// vCPU may run guest code any more, because it could read zeros.
    pub(super) fn give_up(&self, memory: &GuestMemory) {
        let source = Box::new(NotAwaited);
        // A thread that waits for the memory must find the loss when it continues.
        memory.declare_lost(Arc::new(MemoryError::NotSupplied { source }));
        raise(&self.signals.memory_unused);
    }

    /// Reports that the vCPUs are about to run. The caller must check for a loss of memory after
    /// this call, and must not run the vCPUs if there is one.
    pub(super) fn guest_will_run(&self) {
        // This read fails if the guest was not paused, which is harmless.
        let _ = rustix::io::read(&self.signals.guest_halted, &mut [0; size_of::<u64>()]);
    }
}

impl Drop for Pager {
    fn drop(&mut self) {
        raise(&self.signals.guest_halted);
        raise(&self.signals.memory_unused);
        if let Some(thread) = self.thread.take() {
            // This fails if the thread has panicked, which has already been reported.
            let _ = thread.join();
        }
    }
}

/// Makes a signal readable.
fn raise(signal: &OwnedFd) {
    // This write fails only if the counter overflows, and the signal is readable in that case.
    let _ = rustix::io::write(signal, &1_u64.to_ne_bytes());
}

/// Loads memory until none is missing, or until nothing uses the memory any more.
fn run(mut memory: MissingMemory, signals: &Signals, events: &EventSender) {
    match memory.provide_until(&signals.memory_unused) {
        Ok(Progress::Complete) => {
            log::info!("all of the guest memory has been loaded");
            events.send(MachineEvent::MemoryRestored);
        }
        Ok(Progress::Stopped) => {}
        Err(source) => {
            events.send(MachineEvent::MemoryLost { source });
            wait_until_halted(signals);
        }
    }
}

/// Waits until no vCPU is running, up to the time limit.
fn wait_until_halted(signals: &Signals) {
    // The time limit is a small number of seconds.
    let patience = Timespec::try_from(FAILURE_PATIENCE).unwrap_or_default();
    let mut files = [PollFd::new(&signals.guest_halted, PollFlags::IN)];
    // A signal must not end the wait early.
    if retry_on_intr(|| poll(&mut files, Some(&patience))) == Ok(0) {
        log::error!(
            "the guest was not stopped in time after a loss of memory, and may now read zeros"
        );
    }
}

/// Limits this thread to the operations that are necessary to load this memory. The files are open,
/// but a memory server can restart, and the thread then connects to its socket again.
fn confine(memory: &MissingMemory) -> Result<(), MachineError> {
    let confinement = if memory.needs_host_sockets() {
        Confinement::with_host_sockets(ThreadKind::Pager)
    } else {
        Confinement::new(ThreadKind::Pager)
    };
    confinement
        .and_then(|confinement| confinement.apply())
        .map_err(|error| MachineError::exhausted("to confine a thread")(error.into()))
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::Instant;

    use kiln_error_codes::ErrorCode;
    use kiln_memory::{Backing, MemoryState, RamRange};
    use kiln_memory_protocol::Client;
    use kiln_paging::{ServedMemory, ServerSocket};
    use kiln_units::{ByteSize, GuestAddress};
    use libc::{SIGUSR1, c_int, c_void, siginfo_t};
    use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair};
    use vmm_sys_util::signal::{Killable, register_signal_handler};

    use super::*;
    use crate::events::machine_events;

    /// The time limit of the server, which the test does not reach.
    const TIMEOUT: Duration = Duration::from_secs(60);

    /// A signal handler without effect.
    extern "C" fn ignore(_signal: c_int, _info: *mut siginfo_t, _context: *mut c_void) {}

    #[test]
    fn a_signal_does_not_end_the_wait_for_the_vcpus() {
        register_signal_handler(SIGUSR1, ignore).unwrap();
        let signal = || eventfd(0, EventfdFlags::CLOEXEC).unwrap();
        let signals = Arc::new(Signals {
            guest_halted: signal(),
            memory_unused: signal(),
        });
        let waiting = {
            let signals = Arc::clone(&signals);
            thread::spawn(move || wait_until_halted(&signals))
        };
        let end = Instant::now() + Duration::from_millis(200);
        while Instant::now() < end {
            assert!(!waiting.is_finished());
            waiting.kill(SIGUSR1).unwrap();
        }
        raise(&signals.guest_halted);
        waiting.join().unwrap();
    }

    #[test]
    #[ignore = "needs a lab host"]
    fn a_thread_finds_the_loss_after_the_end_of_the_wait() {
        let ram = RamRange {
            start: GuestAddress::new(0),
            size: ByteSize::from_mib(2),
        };
        let memory = GuestMemory::new(&[ram], Backing::Private).unwrap();
        let flags = SocketFlags::CLOEXEC;
        let pair = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, flags, None);
        let (kiln, server) = pair.unwrap();
        let server = thread::spawn(move || {
            let mut client = Client::from(server);
            client.greet().unwrap();
            // The first request gets no response.
            client.receive().unwrap().unwrap();
            client
        });
        let socket = ServerSocket::Connection(kiln);
        let mut withheld = ServedMemory::connect(&memory, "web", socket, TIMEOUT).unwrap();
        withheld.withhold().unwrap();
        let (events, _receiver) = machine_events().unwrap();
        let pager = Pager::start(MissingMemory::Server(Box::new(withheld)), events).unwrap();
        let reader = {
            let memory = memory.clone();
            thread::spawn(move || {
                let value: u64 = memory.read(ram.start).unwrap();
                (value, memory.check_content())
            })
        };
        let _client = server.join().unwrap();
        assert!(!reader.is_finished());
        assert!(matches!(memory.state(), MemoryState::Restoring { .. }));

        pager.give_up(&memory);
        let (value, content) = reader.join().unwrap();
        assert_eq!(value, 0);
        let error = MachineError::from(content.unwrap_err());
        assert_eq!(error.code(), ErrorCode::MemoryNotServed, "{error}");
    }
}
