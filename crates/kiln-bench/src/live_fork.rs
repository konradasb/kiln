//! Forks of a running guest with the `kiln fork` command. Only Kiln has this feature.
//!
//! The time includes the start of the command, as for a user. Each run has a new parent, and the
//! fork with a single child is its first.

use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use crate::fork_children::ForkChildren;
use crate::forkable_parent::{ForkError, MemoryUse, PARENT, Parent};
use crate::guest::Launcher;
use crate::process_memory::PrivateMemory;
use crate::quantity::Quantity;
use crate::series::Series;
use crate::trace::{self, KernelTrace};
use crate::vmm::{GuestSize, Vmm};

/// The idle time of a child before the measurement of its memory, as for every idle guest.
const SETTLING_TIME: Duration = Duration::from_secs(3);

/// The number of children of the larger fork.
const MANY: u32 = 10;

/// Measures forks of a guest with 512 MiB, in milliseconds, and the memory of a child, in MiB.
pub(crate) fn measure(
    launcher: &Launcher,
    vmms: &[Vmm],
    runs: u32,
) -> Result<Vec<Series>, ForkError> {
    let trace = KernelTrace::start(&["sched/sched_process_exec", "kvm/kvm_entry"])
        .map_err(ForkError::Trace)?;
    let quantities = [
        Quantity::milliseconds("Fork: command to child running, 512 MiB"),
        Quantity::milliseconds("Fork: command to child answering on vsock, 512 MiB"),
        Quantity::milliseconds("Fork: command to 10 children running, 512 MiB"),
        Quantity::mebibytes("Fork: private memory of an idle child, without its guest's"),
        Quantity::mebibytes("Fork: page tables of an idle child"),
        Quantity::mebibytes("Fork: memory that the guest of an idle child wrote"),
        Quantity::mebibytes("Fork: all that the host needs for each of 10 idle children"),
    ];
    let series = Series::interleaved(quantities, vmms, runs, |_| {
        let parent = Parent::boot(launcher, GuestSize::DEFAULT, MemoryUse::Loaded)?;
        let one = fork(&parent, &trace, 1)?;
        let memory = memory_when_idle(&one.children)?;
        let [running, answering] = [one.running, one.answering];
        drop(one);
        let used_before = parent.group.used_mib()?;
        let many = fork(&parent, &trace, MANY)?;
        thread::sleep(SETTLING_TIME);
        let used = parent.group.used_mib()? - used_before;
        Ok::<_, ForkError>([
            milliseconds(running),
            milliseconds(answering),
            milliseconds(many.running),
            memory.besides_guest_mib(),
            memory.page_tables_mib(),
            memory.guest_mib(),
            used / f64::from(MANY),
        ])
    })?;
    Ok(series.into())
}

/// Converts a duration to milliseconds.
fn milliseconds(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

/// A timed fork. Both durations begin with the start of the command.
struct TimedFork<'a> {
    /// The children.
    children: ForkChildren<'a>,
    /// The time until the guests of all children ran.
    running: Duration,
    /// The time until the guests of all children had answered.
    answering: Duration,
}

/// Forks a VM with `kiln fork`, and waits until the guest of every child answers.
fn fork<'a>(
    parent: &'a Parent<'a>,
    trace: &KernelTrace,
    count: u32,
) -> Result<TimedFork<'a>, ForkError> {
    trace.clear().map_err(ForkError::Trace)?;
    let started = Instant::now();
    let children = ForkChildren::fork(parent, count)?;
    children.wait_until_answering()?;
    let answering = started.elapsed();
    let trace = trace.read().map_err(ForkError::Trace)?;
    let program = parent.launcher.artifacts().program(Vmm::Kiln);
    Ok(TimedFork {
        running: all_running(&children, &program, &trace)?,
        children,
        answering,
    })
}

/// Returns the time from the start of the command to the first VM entry of the last child.
fn all_running(
    children: &ForkChildren<'_>,
    program: &Path,
    trace: &str,
) -> Result<Duration, ForkError> {
    let mut longest = Duration::ZERO;
    for name in &children.names {
        let tasks = children.process_directory(name)?.join("task");
        let seconds = trace::startup_seconds(trace, program, |thread| tasks.join(thread).exists())
            .ok_or_else(|| ForkError::Incomplete {
                child: name.clone(),
            })?;
        longest = longest.max(Duration::from_secs_f64(seconds));
    }
    Ok(longest)
}

/// Returns the private memory of the first child after the idle time.
fn memory_when_idle(children: &ForkChildren<'_>) -> Result<PrivateMemory, ForkError> {
    thread::sleep(SETTLING_TIME);
    let first = children.names.first().map_or(PARENT, String::as_str);
    let directory = children.process_directory(first)?;
    PrivateMemory::of(&directory, GuestSize::DEFAULT).map_err(|source| ForkError::Memory {
        path: directory,
        source,
    })
}
