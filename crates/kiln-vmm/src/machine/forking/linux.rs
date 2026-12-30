//! Children that are forks of the VM process.
//!
//! The guest memory is a private mapping, so a fork shares it without any preparation. A child also
//! inherits the seccomp filter and the open files.

use std::io;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::sync::Arc;

use kiln_confinement::{Confinement, ConfinementError};
use kiln_spec::{NetworkSpec, SavedClock, VmSpec};
use kiln_trace::Span;
use rustix::process::Pid;

use super::{MachineError, PreparedChild, RestingMachine};
use crate::machine::host_files::OpenNetwork;
use crate::machine::resting::Origin;
use crate::{RestoredMemory, Vm};

/// The main function of a child process. It receives the VM and the inherited files, and returns
/// the exit code of the process. Only the calling thread exists in the child. The function may use
/// memory of the parent, but no other files of the parent, because they are closed. The function
/// must not wait for a thread of the parent, or for a lock that such a thread can hold. The current
/// trace is that of the fork, until the function leaves it with [`kiln_trace::enter`].
pub type ChildMain<'a> = Box<dyn FnOnce(Result<Vm, MachineError>, Vec<OwnedFd>) -> u8 + 'a>;

/// Does nothing, because the VM process creates its children itself.
pub(in crate::machine) fn start_helper() {}

/// Does nothing, like [`start_helper`].
///
/// # Errors
///
/// Never.
#[expect(clippy::unnecessary_wraps, reason = "macOS needs another process")]
pub(in crate::machine) fn require_helper(_spec: &VmSpec) -> Result<(), MachineError> {
    Ok(())
}

/// Confines the VM process with `confine`.
///
/// # Errors
///
/// Fails if `confine` fails.
pub(crate) fn confine_with_helper(
    _spec: &VmSpec,
    _confinement: &Confinement,
    confine: impl FnOnce() -> Result<(), ConfinementError>,
) -> Result<(), ConfinementError> {
    confine()
}

/// Forks this process once for each child. Returns the process IDs, or the error of the host for
/// each child.
///
/// # Errors
///
/// Never.
///
/// # Safety
///
/// The requirements are those of [`Vm::fork`].
#[expect(clippy::unnecessary_wraps, reason = "macOS needs another process")]
pub(super) unsafe fn fork_all(
    machine: &RestingMachine,
    children: Vec<PreparedChild<'_>>,
) -> Result<Vec<io::Result<Pid>>, MachineError> {
    let children = children.into_iter();
    let forks = children
        // SAFETY: the caller guarantees the same.
        .map(|child| unsafe { fork_once(machine, child) })
        .collect();
    Ok(forks)
}

/// Forks this process for one child.
///
/// # Safety
///
/// The requirements are those of [`Vm::fork`].
unsafe fn fork_once(machine: &RestingMachine, child: PreparedChild<'_>) -> io::Result<Pid> {
    let PreparedChild {
        state,
        files,
        own_files,
        run,
    } = child;
    let boot_files = machine.parts.loader.files();
    let mut kept: Vec<_> = own_files.iter().map(AsFd::as_fd).collect();
    kept.extend(files.files());
    kept.extend(kiln_trace::recording_socket());
    kept.extend(boot_files.into_iter().flat_map(|files| files.files()));
    // File descriptors keep their numbers in the child.
    let mut kept: Vec<_> = kept.iter().map(AsRawFd::as_raw_fd).collect();
    kept.extend(machine.memory().descriptors_to_check());
    let main = || {
        let mut span = Span::child("vm.create_child");
        span.set(
            "kiln.vm.name",
            state.spec.name.as_deref().unwrap_or_default(),
        );
        let vm = {
            let _entered = span.enter();
            let (mut state, mut files) = (state, files);
            connect_to_vhost(&mut state.spec.networks, &mut files.devices.networks);
            let machine = RestingMachine::from_origin(Origin {
                state,
                memory: RestoredMemory::from(machine.memory().clone()),
                clock: SavedClock::CatchUp,
                files,
                boot_files: boot_files.map(Arc::clone),
                start: None,
            });
            machine.and_then(|machine| Vm::from_resting(machine, None))
        };
        if vm.is_err() {
            span.fail();
        }
        drop(span);
        run(vm, own_files)
    };
    // SAFETY: The new machine uses only the state, the guest memory and the files in `kept`, and
    // the caller guarantees the same for `run`. No other thread is changing any of these, because
    // all threads are waiting, except the console thread, which does not access them. The console
    // thread may be allocating memory, but the caller guarantees that the allocator supports
    // forks, and that no thread starts or ends.
    unsafe { kiln_fork::fork(&kept, main) }
}

/// Connects the network cards of a child to vhost-net. The connections belong to the calling
/// process, which must therefore be that of the child. If the host refuses a connection, for
/// example because of a limit on the number of threads, Kiln serves the card.
fn connect_to_vhost(cards: &mut [NetworkSpec], networks: &mut [OpenNetwork]) {
    for (card, network) in cards.iter_mut().zip(networks) {
        if let Err(error) = network.connect_to_vhost() {
            let id = card.id.as_deref().unwrap_or_default();
            log::warn!("Kiln serves the network card `{id}` itself: {error}");
            card.vhost = false;
        }
    }
}
