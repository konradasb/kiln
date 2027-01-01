//! The capabilities of a thread, if the user runs Kiln as root without a jail.
//!
//! All files, sockets and devices of a VM are open before the confinement, so its threads need
//! almost none of the capabilities of root. The seccomp filters already deny most of the system
//! calls that check them. Without the capabilities, a mistake in a filter has less effect.

use std::io;

use rustix::thread::{CapabilitySet, CapabilitySets, capabilities, set_capabilities};

use super::HostSockets;
use crate::ThreadKind;

/// Drops the capabilities that a kind of thread does not need. This does not affect the other
/// threads of the process.
///
/// # Errors
///
/// Fails if the kernel rejects the change.
pub(crate) fn drop_unneeded(kind: ThreadKind, host_sockets: HostSockets) -> io::Result<()> {
    let Some(needed) = needed_by(kind, host_sockets) else {
        return Ok(());
    };
    let current = capabilities(None)?;
    if needed.contains(current.permitted) {
        return Ok(());
    }
    Ok(set_capabilities(
        None,
        CapabilitySets {
            effective: current.effective & needed,
            permitted: current.permitted & needed,
            inheritable: CapabilitySet::empty(),
        },
    )?)
}

/// Returns the capabilities that a kind of thread can use. Returns `None` for the thread of a
/// process that drops its capabilities itself.
fn needed_by(kind: ThreadKind, host_sockets: HostSockets) -> Option<CapabilitySet> {
    // Pinned guest memory, which PCI devices of the host access, has no limit with this capability.
    let memory = CapabilitySet::IPC_LOCK;
    // Sockets can belong to other users, or be in their directories.
    let sockets = CapabilitySet::DAC_OVERRIDE;
    match kind {
        ThreadKind::Vcpu
        | ThreadKind::PassthroughVcpu
        | ThreadKind::Worker
        | ThreadKind::DeviceClient
        | ThreadKind::Loader
        | ThreadKind::Pager => Some(match host_sockets {
            HostSockets::Denied => memory,
            HostSockets::Allowed => memory | sockets,
        }),
        // These threads remove the sockets of the VM, and later threads inherit their capabilities.
        ThreadKind::Control | ThreadKind::HotplugControl | ThreadKind::ForkingControl => {
            Some(memory | sockets)
        }
        ThreadKind::Gateway | ThreadKind::RingServer => Some(sockets),
        ThreadKind::FileServer
        | ThreadKind::ForkingFileServer
        | ThreadKind::FileServerStarter
        | ThreadKind::TraceExporter
        | ThreadKind::ImageConverter
        | ThreadKind::ImageDownloader => None,
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;
    use crate::Confinement;

    /// Returns the capabilities of a thread after its confinement.
    fn after(kind: ThreadKind) -> CapabilitySets {
        let confined = thread::spawn(move || {
            drop_unneeded(kind, HostSockets::Denied).unwrap();
            capabilities(None).unwrap()
        });
        confined.join().unwrap()
    }

    #[test]
    fn a_thread_keeps_only_the_capabilities_that_it_needs() {
        let before = capabilities(None).unwrap();
        let worker = after(ThreadKind::Worker);
        assert_eq!(worker.effective, before.effective & CapabilitySet::IPC_LOCK);
        assert_eq!(worker.permitted, before.permitted & CapabilitySet::IPC_LOCK);
        let control = after(ThreadKind::Control);
        let needed = CapabilitySet::IPC_LOCK | CapabilitySet::DAC_OVERRIDE;
        assert_eq!(control.permitted, before.permitted & needed);
        // Other threads are not affected.
        assert_eq!(capabilities(None).unwrap(), before);
    }

    #[test]
    fn a_confined_control_thread_starts_confined_threads() {
        for kind in [ThreadKind::HotplugControl, ThreadKind::ForkingControl] {
            let control = thread::spawn(move || {
                Confinement::new(kind).unwrap().apply().unwrap();
                let worker = Confinement::new(ThreadKind::Worker).unwrap();
                let worker = thread::spawn(move || worker.apply().unwrap());
                worker.join().unwrap();
            });
            control.join().unwrap();
        }
    }
}
