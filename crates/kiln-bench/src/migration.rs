//! Live migration between two processes on one host.
//!
//! The host kernel records the relevant events, so the measurement does not depend on the clock of
//! the guest or on the report of a VMM. The pause lasts from the last return of the source's vCPU
//! from `KVM_RUN` until the first VM entry at the destination.
//!
//! The vCPU is always busy. The vCPU of an idle guest would enter the guest at the next timer
//! interrupt, which can be a second after its resumption.
//!
//! All data crosses a Unix socket, which is faster than any network. The result is therefore the
//! speed of the VMM, not that of the connection.

use std::io;
use std::time::Duration;

use thiserror::Error;

use crate::control::{Attachments, ControlError, ControlledVmm};
use crate::guest::Launcher;
use crate::quantity::Quantity;
use crate::scratch::{ScratchDirectory, ScratchError};
use crate::series::Series;
use crate::trace::{self, KernelTrace};
use crate::vmm::{GuestSize, Vmm};

/// The event for the return of a vCPU from `KVM_RUN`.
const RETURN: &str = "kvm/kvm_userspace_exit";

/// The event for the entry of a vCPU into the guest.
const ENTRY: &str = "kvm/kvm_entry";

/// The command with which the guest uses 200 MiB of its memory. The data is random, because Kiln
/// does not send zeros.
const USE_MEMORY: &str = "dd if=/dev/urandom of=/tmp/used bs=1M count=200";

/// A program that uses the vCPU without writing much memory.
const COMPUTE: &str = "(while :; do :; done) >/dev/null 2>&1 </dev/null &";

/// A program that writes 64 MiB of random data to the same place again and again.
const WRITE: &str = "(while :; do dd if=/tmp/used of=/tmp/used bs=1M skip=100 count=64 \
                     conv=notrunc; done) >/dev/null 2>&1 </dev/null &";

/// The time limit of a command in the guest.
const GUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// The error of a measurement.
#[derive(Debug, Error)]
pub(crate) enum MigrationError {
    /// The VMM or its guest failed.
    #[error(transparent)]
    Control(#[from] ControlError),
    /// The directory for the sockets could not be created.
    #[error(transparent)]
    Scratch(#[from] ScratchError),
    /// Kernel tracing is not available.
    #[error("cannot trace the host kernel: {0}")]
    Trace(#[from] io::Error),
    /// The trace does not contain the expected events.
    #[error("the trace of {} does not contain both ends of the pause", vmm.name())]
    Incomplete {
        /// The VMM.
        vmm: Vmm,
    },
}

/// Measures the migration of a guest that has used 200 of its 512 MiB, in milliseconds: the time
/// from the first request until the guest runs at the destination, and the pause of the guest. The
/// guest first only computes, and then writes memory.
pub(crate) fn measure(
    launcher: &Launcher,
    vmms: &[Vmm],
    runs: u32,
) -> Result<Vec<Series>, MigrationError> {
    let trace = KernelTrace::start(&[RETURN, ENTRY])?;
    let quantities = [
        "Live migration, 512 MiB",
        "Guest pause for a live migration, 512 MiB",
        "Live migration, guest writing 64 MiB repeatedly",
        "Guest pause for a live migration, guest writing 64 MiB repeatedly",
    ];
    let series = Series::interleaved(quantities.map(Quantity::milliseconds), vmms, runs, |vmm| {
        let [total, pause] = migrate(launcher, vmm, &trace, COMPUTE)?;
        let [writing_total, writing_pause] = migrate(launcher, vmm, &trace, WRITE)?;
        Ok::<_, MigrationError>([total, pause, writing_total, writing_pause])
    })?;
    Ok(series.into())
}

/// Migrates a new guest that runs the program `load`. Returns the total time and the pause.
fn migrate(
    launcher: &Launcher,
    vmm: Vmm,
    trace: &KernelTrace,
    load: &str,
) -> Result<[f64; 2], MigrationError> {
    let scratch = ScratchDirectory::create(launcher.scratch_parent())?;
    let source = ControlledVmm::start(launcher, vmm, scratch.path())?;
    source.create(GuestSize::DEFAULT, Attachments::default())?;
    source.boot()?;
    source.wait_for_guest()?;
    source.run_in_guest(USE_MEMORY, GUEST_TIMEOUT)?;
    source.run_in_guest(load, GUEST_TIMEOUT)?;
    source.release_vsock_socket()?;
    let directory = scratch.create_subdirectory("destination")?;
    let destination = ControlledVmm::start(launcher, vmm, &directory)?;

    let tasks_of = |controlled: &ControlledVmm<'_>| controlled.process_directory().join("task");
    let (sources, destinations) = (tasks_of(&source), tasks_of(&destination));
    // The source enters the guest thousands of times, which would fill the buffer. Its threads
    // no longer exist at the end if the process has ended.
    let threads = trace::threads_in(&sources)?;
    let others: Vec<_> = threads
        .iter()
        .map(|id| format!("common_pid != {id}"))
        .collect();
    trace.filter(ENTRY, &others.join(" && "))?;
    trace.restart()?;
    source.migrate(&destination, &scratch.path().join("migration.sock"))?;
    let text = trace.read()?;

    let is_destination = |thread: &str| destinations.join(thread).exists();
    let total = trace::seconds_to_first_entry(&text, is_destination);
    let is_source = |thread: &str| threads.iter().any(|id| id == thread);
    let pause = trace::pause_seconds(&text, is_source, is_destination);
    let (total, pause) = total.zip(pause).ok_or(MigrationError::Incomplete { vmm })?;
    // This fails if the guest does not run at the destination.
    destination.pause()?;
    Ok([total, pause].map(|seconds| seconds * 1000.0))
}
