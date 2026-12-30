//! Events of a machine, for the thread that owns the machine.

use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use kiln_block::ServerError;
use kiln_boot::BootError;
use kiln_debugger::Trap;
use kiln_hypervisor::HypervisorError;
use kiln_memory::MemoryError;
use kiln_migration::Handover;
use kiln_snapshot::{Description, SnapshotId};
use kiln_units::ByteSize;
use rustix::event::{EventfdFlags, eventfd};

use crate::migration::UnreleasedVm;
use crate::{Saved, SnapshotError, SnapshotProgress};

/// An event of a machine, or a request of the user at the console. The machine still exists, and
/// its owner decides how to react.
#[derive(Debug)]
pub enum MachineEvent {
    /// The guest has requested a reset, usually for a reboot.
    Reset,
    /// The guest has powered off the machine.
    PowerOff,
    /// The guest kernel has panicked. It may still write messages or a crash dump, and then resets
    /// the machine or halts.
    GuestPanicked,
    /// A vCPU has shut down after a triple fault.
    VcpuShutDown {
        /// The index of the vCPU.
        vcpu_index: usize,
    },
    /// A vCPU has failed.
    VcpuFailed {
        /// The index of the vCPU.
        vcpu_index: usize,
        /// The cause.
        source: HypervisorError,
    },
    /// A vCPU has reached a trap for the debugger of the guest.
    VcpuTrapped {
        /// The index of the vCPU.
        vcpu_index: usize,
        /// The trap.
        trap: Trap,
    },
    /// The remaining part of the boot files cannot be loaded. From now on, the guest reads zeros in
    /// its place.
    LoadFailed {
        /// The cause.
        source: BootError,
    },
    /// The memory of a restored guest can no longer be read. The guest blocks on access to missing
    /// pages, and never reads incorrect data.
    MemoryLost {
        /// The cause.
        source: Arc<MemoryError>,
    },
    /// A disk server did not provide a part of an image in time, and the spec requires a stop of
    /// the VM. The guest still waits for the data.
    DiskNotServed {
        /// The ID of the disk.
        id: String,
        /// The path of the socket.
        path: PathBuf,
        /// The cause.
        source: ServerError,
    },
    /// All memory of a restored guest has been loaded.
    MemoryRestored,
    /// The guest has the requested memory size. This event occurs once for each request.
    MemoryResized {
        /// The size of the memory that was added since the boot.
        plugged: ByteSize,
    },
    /// The host failed to add or remove memory, and could not undo the change. The vCPUs and the
    /// devices of the host may access different memory.
    MemoryNotRestored {
        /// The cause.
        source: HypervisorError,
    },
    /// The guest has released a device, and expects its removal.
    DeviceEjected,
    /// The overlays of ejected disks are complete, or cannot be written. The disks can be removed
    /// without a wait.
    EjectedDisksWritten,
    /// The guest has released a vCPU, which must stop.
    VcpuReleased,
    /// The user has pressed the key that ends the VM.
    EndKey,
    /// The progress of a snapshot. This event occurs only for slow snapshots, and only a few times.
    SnapshotProgress(SnapshotProgress),
    /// A copy of the memory for a snapshot has completed while the guest was running, or has
    /// failed.
    MemoryCopied {
        /// The ID of the future snapshot.
        id: SnapshotId,
        /// The size of the copy in bytes, or the reason for the failure of the snapshot.
        result: Result<u64, SnapshotError>,
    },
    /// A snapshot contains the state and the memory of the guest, so the guest can resume. The
    /// copies of the disks are still incomplete, or some files are not durable yet.
    SnapshotCaptured {
        /// The ID of the snapshot.
        id: SnapshotId,
    },
    /// A snapshot or a merge of disk layers has completed or failed.
    SnapshotEnded {
        /// The ID of the snapshot.
        id: SnapshotId,
        /// The result.
        result: Result<Saved, SnapshotError>,
    },
    /// The destination of a migration has all contents of the VM. The guest is paused, and still
    /// belongs to this process.
    VmSent(UnreleasedVm),
    /// The handover of the VM to the destination of a migration has ended.
    VmHandedOver {
        /// The description of the VM at the pause.
        description: Description,
        /// The result.
        handover: Handover,
    },
}

/// The receiver of machine events. Its file descriptor is readable when there may be an event, so
/// the owner can also wait for other files.
#[derive(Debug)]
pub struct MachineEvents {
    /// The channel.
    receiver: Receiver<MachineEvent>,
    /// The event file, which is signalled for each event.
    signal: Arc<OwnedFd>,
    /// The requests of the guest that are in the channel.
    pending: Arc<PendingRequests>,
}

/// The sender of machine events. It never blocks.
#[derive(Clone, Debug)]
pub(crate) struct EventSender {
    /// The channel.
    sender: Sender<MachineEvent>,
    /// The event file, which is signalled for each event.
    signal: Arc<OwnedFd>,
    /// The requests of the guest that are in the channel.
    pending: Arc<PendingRequests>,
}

/// The requests of the guest that the owner of the machine has not received yet. A guest can repeat
/// them without a limit, so the channel contains at most one event for each.
#[derive(Debug, Default)]
struct PendingRequests {
    /// The request for a reset.
    reset: AtomicBool,
    /// The request to power off.
    power_off: AtomicBool,
}

impl PendingRequests {
    /// Returns the flag for an event, if the event is such a request.
    fn flag(&self, event: &MachineEvent) -> Option<&AtomicBool> {
        match event {
            MachineEvent::Reset => Some(&self.reset),
            MachineEvent::PowerOff => Some(&self.power_off),
            _ => None,
        }
    }
}

/// Returns a connected sender and receiver.
///
/// # Errors
///
/// Fails if this process has reached its limit of open files.
pub(crate) fn machine_events() -> io::Result<(EventSender, MachineEvents)> {
    let signal = eventfd(0, EventfdFlags::NONBLOCK | EventfdFlags::CLOEXEC)?;
    let signal = Arc::new(signal);
    let (sender, receiver) = channel();
    let pending = Arc::new(PendingRequests::default());
    let sender = EventSender {
        sender,
        signal: Arc::clone(&signal),
        pending: Arc::clone(&pending),
    };
    let events = MachineEvents {
        receiver,
        signal,
        pending,
    };
    Ok((sender, events))
}

impl EventSender {
    /// Sends an event. Has no effect if the receiver no longer exists, or if it has not received
    /// the same request of the guest yet.
    pub(crate) fn send(&self, event: MachineEvent) {
        let flag = self.pending.flag(&event);
        if flag.is_some_and(|is_pending| is_pending.swap(true, Ordering::AcqRel)) {
            return;
        }
        if self.sender.send(event).is_ok() {
            // This write fails only if the counter overflows, and the file is readable in that
            // case.
            let _ = rustix::io::write(&self.signal, &1_u64.to_ne_bytes());
        }
    }

    /// Returns a handle that wakes up the owner of the machine without an event.
    pub(crate) fn signal(&self) -> Arc<OwnedFd> {
        Arc::clone(&self.signal)
    }
}

impl MachineEvents {
    /// Returns the next event, if there is one.
    #[must_use]
    pub fn take(&self) -> Option<MachineEvent> {
        let event = self.receiver.try_recv().ok();
        if event.is_none() {
            // A later event signals the file again. An event that arrived in the meantime is
            // returned by the next call, because callers repeat the call until it returns `None`.
            let _ = rustix::io::read(&self.signal, &mut [0; 8]);
            return self
                .receiver
                .try_recv()
                .ok()
                .map(|event| self.received(event));
        }
        event.map(|event| self.received(event))
    }

    /// Waits for the next event. Returns `None` after the timeout.
    #[must_use]
    pub fn wait(&self, timeout: Duration) -> Option<MachineEvent> {
        let event = self.receiver.recv_timeout(timeout).ok();
        event.map(|event| self.received(event))
    }

    /// Permits the guest to repeat a request.
    fn received(&self, event: MachineEvent) -> MachineEvent {
        if let Some(is_pending) = self.pending.flag(&event) {
            is_pending.store(false, Ordering::Release);
        }
        event
    }
}

impl AsFd for MachineEvents {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.signal.as_fd()
    }
}

#[cfg(test)]
mod tests {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};

    use super::*;

    fn is_readable(events: &MachineEvents) -> bool {
        let mut files = [PollFd::new(events, PollFlags::IN)];
        poll(&mut files, Some(&Timespec::default())).unwrap() == 1
    }

    #[test]
    fn the_file_is_readable_if_there_are_events() {
        let (sender, events) = machine_events().unwrap();
        assert!(!is_readable(&events));
        sender.send(MachineEvent::Reset);
        sender.send(MachineEvent::EndKey);
        assert!(is_readable(&events));
        assert!(matches!(events.take(), Some(MachineEvent::Reset)));
        assert!(is_readable(&events));
        assert!(matches!(events.take(), Some(MachineEvent::EndKey)));
        assert!(events.take().is_none());
        assert!(!is_readable(&events));
        sender.send(MachineEvent::Reset);
        assert!(is_readable(&events));
    }

    #[test]
    fn repeated_requests_of_a_guest_are_one_event() {
        let (sender, events) = machine_events().unwrap();
        for _ in 0..1000 {
            sender.clone().send(MachineEvent::Reset);
            sender.send(MachineEvent::PowerOff);
        }
        assert!(matches!(events.take(), Some(MachineEvent::Reset)));
        sender.send(MachineEvent::Reset);
        let next = events.wait(Duration::ZERO);
        assert!(matches!(next, Some(MachineEvent::PowerOff)));
        assert!(matches!(events.take(), Some(MachineEvent::Reset)));
        assert!(events.take().is_none());
    }
}
