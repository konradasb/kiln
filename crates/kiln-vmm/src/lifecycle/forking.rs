//! Forking of a VM: the VM is paused, its children are created, and the VM resumes.
#![expect(unsafe_code, reason = "a fork is unsafe")]

use std::io;

use kiln_block::{NewOverlay, OverlayLocation};
use kiln_error_codes::ErrorCode;
use kiln_memory::MemoryState;
use kiln_spec::{NetworkSpec, VmSpec};
use kiln_trace::try_in_span;
use rustix::process::Pid;
use thiserror::Error;

use super::rest::{Released, Restless};
use super::{Phase, Vm, VmState};
use crate::machine::{RestingMachine, settle, settle_in_the_background};
use crate::{Child, ChildNetwork, MachineError};

/// The reason why a VM cannot be forked. The VM continues as before, unless the variant says
/// otherwise.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ForkError {
    /// The confinement of the VM process does not allow forks.
    #[error("the VM is not forkable")]
    NotForkable,
    /// The VM is neither running nor paused.
    #[error("the VM is {state} and cannot be forked")]
    NothingToFork {
        /// The state of the VM.
        state: VmState,
    },
    /// The VM has a device that cannot be shared or copied.
    #[error("the VM has {device}, which its children cannot share")]
    Device {
        /// The device.
        device: String,
    },
    /// Only one of the child and the VM has a vsock device.
    #[error(
        "the child `{child}` must have a vsock socket if and only if the VM has a vsock device"
    )]
    Vsock {
        /// The name of the child.
        child: String,
    },
    /// The child and the VM have different numbers of networks.
    #[error("the child `{child}` must have {expected} networks, like the VM, but has {given}")]
    Networks {
        /// The name of the child.
        child: String,
        /// The number of network cards of the VM.
        expected: usize,
        /// The number of networks of the child.
        given: usize,
    },
    /// The child has a tap device for a network card with egress rules.
    #[error(
        "the child `{child}` requires a network managed by Kiln for the network card `{card}`, \
         because the card has egress rules"
    )]
    RulesLost {
        /// The name of the child.
        child: String,
        /// The ID of the network card.
        card: String,
    },
    /// The network of a child has another number of queue pairs than the network card.
    #[error(
        "the network card `{card}` has {expected} queue pairs, but the network for it of the child \
         `{child}` has {given}"
    )]
    Queues {
        /// The name of the child.
        child: String,
        /// The ID of the network card.
        card: String,
        /// The number of queue pairs of the network card.
        expected: u32,
        /// The number of queue pairs of the new network.
        given: usize,
    },
    /// The network of a child has a wrong number of files for vhost-net.
    #[error(
        "the network card `{card}` requires {expected} open files of vhost-net, if any, but the \
         network for it of the child `{child}` has {given}"
    )]
    Vhost {
        /// The name of the child.
        child: String,
        /// The ID of the network card.
        card: String,
        /// The number of queue pairs, or 0 if the card does not have `vhost`.
        expected: usize,
        /// The number of files.
        given: usize,
    },
    /// The number of new overlays differs from the number of disks with an overlay.
    #[error(
        "`{name}` requires {expected} new overlays, one for each disk with an overlay, but has \
         {given}"
    )]
    Overlays {
        /// The name of the child or of the VM itself.
        name: String,
        /// The number of disks with an overlay.
        expected: usize,
        /// The number of new overlays.
        given: usize,
    },
    /// A new overlay is persistent, but the overlay below it is temporary.
    #[error(
        "the overlay of the disk `{disk}` is temporary, so the new one for `{name}` must be \
         temporary too"
    )]
    KeptOverlay {
        /// The name of the child or of the VM itself.
        name: String,
        /// The ID of the disk.
        disk: String,
    },
    /// A snapshot of the VM is in progress.
    #[error("a snapshot of the VM is in progress")]
    SnapshotInProgress,
    /// A debugger is attached to the VM, and controls when the guest runs.
    #[error("a debugger is attached to the VM")]
    DebuggerAttached,
    /// The deadline of the VM has passed. A child would have a new deadline, and could run.
    #[error("the deadline of the VM has passed")]
    DeadlinePassed,
    /// The state or the memory of the machine cannot be saved.
    #[error(transparent)]
    Machine(#[from] MachineError),
    /// The machine has failed, and the VM has stopped.
    #[error("the VM stopped before the fork")]
    Ended,
}

/// The processes that a fork has created. The caller must wait for the end of each process, or
/// ignore `SIGCHLD`.
#[derive(Debug)]
pub struct Forked {
    /// The process of each child, or the error of the host.
    pub children: Vec<io::Result<Pid>>,
    /// The process that makes the previous state of the disks durable, if necessary, and then
    /// exits. Until then, every flush of a disk with an overlay blocks in all guests. If the
    /// process fails or is killed, these flushes fail.
    pub settler: Option<Pid>,
}

impl ForkError {
    /// Returns the error code.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::NotForkable => ErrorCode::NotForkable,
            Self::NothingToFork { .. } | Self::Ended => ErrorCode::StateNotAllowed,
            Self::Device { .. } => ErrorCode::DeviceNotForkable,
            Self::Vsock { .. }
            | Self::Networks { .. }
            | Self::Queues { .. }
            | Self::Vhost { .. }
            | Self::RulesLost { .. }
            | Self::Overlays { .. }
            | Self::KeptOverlay { .. } => ErrorCode::InvalidValue,
            Self::SnapshotInProgress => ErrorCode::SnapshotInProgress,
            Self::DebuggerAttached => ErrorCode::DebuggerAttached,
            Self::DeadlinePassed => ErrorCode::DeadlinePassed,
            Self::Machine(error) => error.code(),
        }
    }

    /// Returns the fix, if the text of the error does not contain it.
    #[must_use]
    pub fn fix(&self) -> Option<String> {
        match self {
            Self::NotForkable => {
                Some("create the VM with `lifecycle.forkable = true` in its spec".to_owned())
            }
            Self::DeadlinePassed => Some(super::deadline::FIX.to_owned()),
            Self::Machine(error) => error.fix(),
            _ => None,
        }
    }
}

impl Vm {
    /// Forks this process once for each child. Each child continues at the current state of the VM.
    /// The VM is paused in the meantime.
    ///
    /// For each disk with an overlay, the current overlay becomes a read-only layer that all VMs
    /// share. This VM therefore also needs a new overlay for each such disk, in the order of the
    /// spec. A new overlay is unused if the guest has not written to the previous one:
    /// [`Self::spec`] contains the actual overlays. The caller must remove unused files. A
    /// temporary overlay requires temporary overlays on top of it, which need no storage.
    ///
    /// # Errors
    ///
    /// Fails if the VM is not forkable, is neither running nor paused, or if its state cannot be
    /// saved. No child exists in these cases.
    ///
    /// # Safety
    ///
    /// A child has a copy of the memory of this process, but only the calling thread. A lock that
    /// another thread holds during the call is therefore never released in the child:
    ///
    /// - The allocator and the logger of the program must support forks, as for
    ///   [`allow_forks_with_threads`](crate::allow_forks_with_threads).
    /// - No other thread of the program may start or end during the call, because the standard
    ///   library takes a global lock for both.
    /// - The function of each child must meet the requirements of [`ChildMain`](crate::ChildMain).
    pub unsafe fn fork(
        &mut self,
        children: Vec<Child<'_>>,
        overlays: Vec<NewOverlay>,
    ) -> Result<Forked, ForkError> {
        // SAFETY: the caller guarantees the same.
        let fork = || unsafe { self.perform_fork(children, overlays) };
        try_in_span("vm.fork", fork)
    }

    /// Forks this process within the span of the fork.
    ///
    /// # Safety
    ///
    /// The requirements are those of [`Self::fork`].
    unsafe fn perform_fork(
        &mut self,
        children: Vec<Child<'_>>,
        overlays: Vec<NewOverlay>,
    ) -> Result<Forked, ForkError> {
        if !self.spec.lifecycle.forkable {
            return Err(ForkError::NotForkable);
        }
        if let Some(device) = unshareable_device(&self.spec) {
            return Err(ForkError::Device { device });
        }
        self.check_resources(&children, &overlays)?;
        if self.has_passed_deadline() {
            return Err(ForkError::DeadlinePassed);
        }
        let (mut machine, afterwards) =
            self.come_to_rest(Released::Removed)
                .map_err(|error| match error {
                    Restless::State(state) => ForkError::NothingToFork { state },
                    Restless::Saving => ForkError::SnapshotInProgress,
                    Restless::Debugged => ForkError::DebuggerAttached,
                    Restless::Unchanged(error) => ForkError::Machine(error),
                    Restless::Ended => ForkError::Ended,
                })?;
        // The guest may have released devices immediately before the pause. The resources would
        // then belong to other devices.
        if let Err(error) = self.check_resources(&children, &overlays) {
            self.phase = Phase::Paused(Box::new(machine.wake()));
            self.go_on(afterwards);
            return Err(error);
        }
        let mut settlers = Vec::new();
        let is_restoring = |machine: &RestingMachine| {
            matches!(machine.memory().state(), MemoryState::Restoring { .. })
        };
        let was_restoring = is_restoring(&machine);
        // SAFETY: the caller guarantees the same.
        let children = unsafe { machine.fork(children, overlays, &mut settlers) };
        // The children need all of the memory, so the fork loads it first. The fork can still fail
        // afterwards.
        self.is_memory_restored |= was_restoring && !is_restoring(&machine);
        let machine = machine.wake();
        self.spec.disks.clone_from(&machine.spec().disks);
        self.phase = Phase::Paused(Box::new(machine));
        self.go_on(afterwards);
        match children {
            Ok(children) => Ok(Forked {
                children,
                // SAFETY: the caller guarantees that the allocator supports forks.
                settler: unsafe { settle_in_the_background(settlers) },
            }),
            Err(error) => {
                // The caller does not receive the process IDs, so this process does the work
                // itself.
                settle(settlers);
                Err(error.into())
            }
        }
    }

    /// Checks that the children and this VM have a resource for each of its devices, and no others.
    fn check_resources(
        &self,
        children: &[Child<'_>],
        overlays: &[NewOverlay],
    ) -> Result<(), ForkError> {
        for child in children {
            fits(child, &self.spec)?;
        }
        check_overlays(self.name(), overlays, &self.spec)
    }
}

/// Checks that a child has a resource for each device of the VM, and no others.
fn fits(child: &Child<'_>, spec: &VmSpec) -> Result<(), ForkError> {
    let name = || child.name.clone();
    if child.vsock.is_some() != spec.vsock.is_some() {
        return Err(ForkError::Vsock { child: name() });
    }
    check_networks(&child.name, &child.networks, &spec.networks)?;
    check_overlays(&child.name, &child.overlays, spec)
}

/// Checks that a child has a suitable network for each network card.
fn check_networks(
    name: &str,
    networks: &[ChildNetwork],
    cards: &[NetworkSpec],
) -> Result<(), ForkError> {
    if cards.len() != networks.len() {
        return Err(ForkError::Networks {
            child: name.to_owned(),
            expected: cards.len(),
            given: networks.len(),
        });
    }
    for (card, network) in cards.iter().zip(networks) {
        let child = name.to_owned();
        let id = card.id.clone().unwrap_or_default();
        if card.has_rules() && matches!(network, ChildNetwork::Tap { .. }) {
            return Err(ForkError::RulesLost { child, card: id });
        }
        let queue_count = network.queue_count();
        if usize::try_from(card.queues) != Ok(queue_count) {
            return Err(ForkError::Queues {
                child,
                card: id,
                expected: card.queues,
                given: queue_count,
            });
        }
        check_vhost_files(name, card, queue_count, network.vhost_file_count())?;
    }
    Ok(())
}

/// Checks the number of files with which the host kernel is to serve a network card of a child.
/// Without files, Kiln serves the card.
fn check_vhost_files(
    child: &str,
    card: &NetworkSpec,
    queue_count: usize,
    given: usize,
) -> Result<(), ForkError> {
    let expected = if card.vhost { queue_count } else { 0 };
    if given == 0 || given == expected {
        return Ok(());
    }
    Err(ForkError::Vhost {
        child: child.to_owned(),
        card: card.id.clone().unwrap_or_default(),
        expected,
        given,
    })
}

/// Checks that there is a new overlay for each disk with an overlay, and that no persistent overlay
/// is on top of a temporary one.
fn check_overlays(name: &str, overlays: &[NewOverlay], spec: &VmSpec) -> Result<(), ForkError> {
    let disks = spec.disks.iter();
    let expected = disks.filter(|disk| disk.has_overlay()).count();
    let given = overlays.len();
    if expected != given {
        return Err(ForkError::Overlays {
            name: name.to_owned(),
            expected,
            given,
        });
    }
    let disks = spec.disks.iter().filter(|disk| disk.has_overlay());
    let is_kept = |new: &NewOverlay| matches!(new.location(), OverlayLocation::File(_));
    let mut pairs = disks.zip(overlays);
    match pairs.find(|(disk, new)| disk.temporary_overlay.is_some() && is_kept(new)) {
        Some((disk, _)) => Err(ForkError::KeptOverlay {
            name: name.to_owned(),
            disk: disk.id.clone().unwrap_or_default(),
        }),
        None => Ok(()),
    }
}

/// Returns the first device that prevents a fork, for an error message.
fn unshareable_device(spec: &VmSpec) -> Option<String> {
    let mut disks = spec.disks.iter();
    let disk = disks.find(|disk| !disk.read_only && !disk.has_overlay())?;
    let id = disk.id.as_deref().unwrap_or_default();
    Some(format!("the writable disk `{id}` without an overlay"))
}

#[cfg(test)]
mod tests {
    use kiln_spec::DiskSpec;

    use super::*;

    #[test]
    fn a_writable_disk_without_an_overlay_prevents_a_fork() {
        let disk = |read_only, overlay: Option<&str>| DiskSpec {
            read_only,
            overlay: overlay.map(Into::into),
            ..DiskSpec::new("disk")
        };
        let mut spec = VmSpec {
            disks: vec![disk(true, None), disk(false, Some("overlay"))],
            ..VmSpec::default()
        };
        spec.name_devices();
        assert_eq!(unshareable_device(&spec), None);
        spec.disks.push(disk(false, None));
        spec.name_devices();
        assert_eq!(
            unshareable_device(&spec).unwrap(),
            "the writable disk `disk2` without an overlay"
        );
    }

    #[test]
    fn a_child_has_all_files_of_vhost_net_or_none() {
        let check = |vhost, given| {
            let card = NetworkSpec {
                id: Some("net0".to_owned()),
                vhost,
                ..NetworkSpec::default()
            };
            check_vhost_files("web-1", &card, 2, given)
        };
        for (vhost, given) in [(true, 2), (true, 0), (false, 0)] {
            assert!(check(vhost, given).is_ok(), "{vhost}, {given}");
        }
        for (vhost, given, expected) in [(true, 1, 2), (true, 3, 2), (false, 2, 0)] {
            let error = check(vhost, given).unwrap_err();
            assert_eq!(error.code(), ErrorCode::InvalidValue);
            let count = format!("requires {expected} open files");
            assert!(error.to_string().contains(&count), "{error}");
        }
    }
}
