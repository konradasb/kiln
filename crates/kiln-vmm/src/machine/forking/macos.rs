//! Children that another process creates.
//!
//! A process that was forked from that of a VM cannot create a VM: the library of
//! Hypervisor.framework remembers that its process has one, and the fork inherits this memory. A
//! fork also has to protect each written page of the guest, and does so slowly while the pages are
//! mapped into the VM. Each process of a forkable VM therefore forks a *helper* before it uses the
//! framework:
//!
//! ```text
//!   VM process ── state, files, copies of the memory ──▶ helper ── fork ──▶ child
//!       ▲                                                  │                  │
//!       └────────────────── process IDs ───────────────────┘                  └── its own helper
//! ```
//!
//! The copies are copy-on-write, and the children inherit them from the helper. The helper has the
//! same sandbox profile as the VM process, and exits with it. See decision 0267.

mod child;
mod helper;
mod messages;
mod parcel;
mod service;

use std::borrow::Cow;
use std::io;
use std::os::fd::OwnedFd;
use std::sync::OnceLock;

use kiln_confinement::{Confinement, ConfinementError};
use kiln_spec::VmSpec;
use rustix::process::Pid;

use super::{MachineError, PreparedChild, RestingMachine};
use crate::Vm;
use parcel::Parcel;

pub(in crate::machine) use helper::start as start_helper;

/// The message to the main function of a child, which [`set_main_of_children`] has set.
pub type ChildMain<'a> = Cow<'a, [u8]>;

/// The main function of all child processes. It receives the VM, the files and the message of the
/// child, and returns the exit code of the process. The process is a fork of the parent from the
/// time before its VM existed, so it has none of the later memory of the parent. Only the calling
/// thread exists.
pub type MainOfChildren = fn(Result<Vm, MachineError>, Vec<OwnedFd>, &[u8]) -> u8;

/// The main function, once it is set.
static MAIN: OnceLock<MainOfChildren> = OnceLock::new();

/// Sets the main function of all child processes, which every program with forkable VMs must do
/// before it creates a VM. Later calls have no effect.
pub fn set_main_of_children(main: MainOfChildren) {
    let _ = MAIN.set(main);
}

/// Checks that a helper exists if a VM with this spec needs one.
///
/// # Errors
///
/// Fails with the reason why the helper could not be started, or has ended.
pub(in crate::machine) fn require_helper(spec: &VmSpec) -> Result<(), MachineError> {
    if spec.lifecycle.forkable {
        helper::check().map_err(MachineError::exhausted("to start a process"))?;
    }
    Ok(())
}

/// Confines the VM process with `confine`, and the helper in the same way. A VM that is not
/// forkable needs no helper, which then exits.
///
/// # Errors
///
/// Fails if `confine` fails, or if the helper cannot be confined.
pub(crate) fn confine_with_helper(
    spec: &VmSpec,
    confinement: &Confinement,
    confine: impl FnOnce() -> Result<(), ConfinementError>,
) -> Result<(), ConfinementError> {
    let rules = confinement.rules().filter(|_| spec.lifecycle.forkable);
    let Some(rules) = rules else {
        helper::end();
        return confine();
    };
    let failed = |error: io::Error| ConfinementError::Profile(error.to_string());
    // The system needs milliseconds to compile a profile, and does so for both at the same time.
    helper::begin_confinement(rules).map_err(failed)?;
    confine()?;
    helper::finish_confinement().map_err(failed)
}

/// Lets the helper create one process for each child. Returns the process IDs, or the error of the
/// host for each child.
///
/// # Errors
///
/// Fails if the memory or an open file cannot be passed on, or if the helper has ended. No child
/// exists then.
///
/// # Safety
///
/// The requirements are those of [`Vm::fork`].
pub(super) unsafe fn fork_all(
    machine: &RestingMachine,
    children: Vec<PreparedChild<'_>>,
) -> Result<Vec<io::Result<Pid>>, MachineError> {
    let boot_files = machine.parts.loader.files();
    let parcels = children
        .into_iter()
        .map(|child| Parcel::pack(child, boot_files.map(|files| &**files)));
    let parcels: Vec<_> = parcels.collect::<Result<_, MachineError>>()?;
    let memory = machine.memory();
    // SAFETY: this process forks only the process for the disk writes from now on, which does not
    // use the guest memory, and exits without dropping it.
    unsafe { memory.keep_from_forks()? };
    machine.parts.board.vm.prepare_memory_copy()?;
    let copies = memory.copies_to_send()?;
    helper::fork(copies, &parcels).map_err(MachineError::exhausted("to fork the VM"))
}
