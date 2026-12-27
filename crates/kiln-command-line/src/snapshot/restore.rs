//! `kiln snapshot restore`: restores a snapshot as a new background VM.

use std::io::Write;
use std::num::NonZeroU32;
use std::path::{self, Path, PathBuf};

use clap::{Args, ValueEnum};
use kiln_spec::{MemoryLoad, MemorySource, SavedClock, SavedMemory};

use super::source::SnapshotSource;
use crate::Error;
use crate::background::BackgroundVm;
use crate::failure::{Failure, host_failure};
use crate::override_flags::OverrideFlags;

/// The number of milliseconds in a second.
const MILLISECONDS: NonZeroU32 = NonZeroU32::new(1000).unwrap();

/// The arguments of `kiln snapshot restore`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln snapshot restore web.snapshot
  kiln snapshot restore --paused web.snapshot && kiln resume web
  kiln snapshot restore --name web2 --net net0=tap7 --disk disk0=copy.img web.snapshot
  kiln snapshot restore --parent web-1 --parent web-2 web-3
  kiln snapshot restore --memory-server /run/memory.sock web.snapshot
  kiln snapshot restore - < web.stream

The command prints the name of the new VM. By default, the VM uses the host resources of the saved
VM, such as its tap devices and disk files. Flags replace these resources, but cannot change what
the guest sees. The content of each disk must be the same as when the snapshot was created. If the
snapshot contains the writes to a disk, choose a new overlay for the disk:
--disk disk0=overlay=new.overlay or --disk disk0=temporary_overlay=/var/tmp. The root disk of a VM
from a container image gets a new overlay by itself.

An incremental snapshot requires all its ancestors up to a full snapshot. Name each with --parent,
in any order. `kiln snapshot inspect` prints the ID of a snapshot and of its parent.

A snapshot can be restored any number of times. The VM reads memory and disks from the snapshot
while it runs, so do not change the files. With --load eager, this applies only to the disks. With a
memory server, which is a program that you provide, the directory needs only the file `state` and
the files of the disks.

A stream from `kiln snapshot create` can be restored directly, from standard input or a file. Kiln
then reads the whole stream before the guest runs. This requires a full snapshot in which each disk
has a `temporary_overlay`. Store any other stream with `kiln snapshot receive` first.")]
pub(super) struct Restore {
    /// Leave the VM paused.
    #[arg(long)]
    paused: bool,
    /// When to read the memory: `lazy`, on first access, or `eager`, before the guest runs.
    #[arg(long, value_enum, value_name = "WHEN", default_value = "lazy")]
    load: Load,
    /// Directory of an ancestor of an incremental snapshot. Can be repeated.
    #[arg(long = "parent", value_name = "DIRECTORY")]
    parents: Vec<PathBuf>,
    /// Load the memory from the memory server at this Unix socket. /dev/fd/N is an inherited
    /// connection.
    #[arg(long, value_name = "SOCKET")]
    memory_server: Option<PathBuf>,
    /// Time limit for each response of the memory server, in seconds. Kiln then stops the VM
    /// [default: 60].
    #[arg(long, value_name = "SECONDS", requires = "memory_server")]
    memory_timeout: Option<NonZeroU32>,
    /// Time of the guest's clocks and timers: `catch-up` advances them to the current time, and
    /// `continue` resumes them at the time of the snapshot.
    #[arg(long, value_enum, value_name = "TIME", default_value = "catch-up")]
    clock: Clock,
    /// The new host resources of the VM.
    #[command(flatten)]
    overrides: OverrideFlags,
    /// Directory of the snapshot, a file with a stream, or - for a stream on standard input.
    #[arg(value_name = "SNAPSHOT")]
    snapshot: PathBuf,
}

/// The time at which the memory of a snapshot is read.
#[derive(Clone, Copy, Debug, ValueEnum)]
enum Load {
    /// On first access.
    Lazy,
    /// Before the guest runs.
    Eager,
}

impl From<Load> for MemoryLoad {
    fn from(load: Load) -> Self {
        match load {
            Load::Lazy => Self::Lazy,
            Load::Eager => Self::Eager,
        }
    }
}

/// The time of the guest's clocks after a restore.
#[derive(Clone, Copy, Debug, ValueEnum)]
enum Clock {
    /// The clocks advance to the current time.
    CatchUp,
    /// The clocks resume at the time of the snapshot.
    Continue,
}

impl From<Clock> for SavedClock {
    fn from(clock: Clock) -> Self {
        match clock {
            Clock::CatchUp => Self::CatchUp,
            Clock::Continue => Self::Continue,
        }
    }
}

impl Restore {
    /// Returns the source of the VM's memory.
    fn memory(&self) -> Result<SavedMemory, Error> {
        let load = self.load.into();
        let Some(socket) = &self.memory_server else {
            return Ok(SavedMemory::from(load));
        };
        Ok(SavedMemory {
            load,
            source: MemorySource::Server,
            socket: Some(absolute(socket)?),
            timeout_ms: self
                .memory_timeout
                .map(|time| time.saturating_mul(MILLISECONDS)),
        })
    }

    /// Restores the VM, and prints its name.
    pub(super) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        let source = SnapshotSource::open(&self.snapshot)?;
        let parents = self.parents.iter().map(|parent| absolute(parent));
        let vm = BackgroundVm::restore(
            source,
            parents.collect::<Result<_, _>>()?,
            self.overrides.overrides()?,
            self.memory()?,
            self.clock.into(),
        )?;
        if !self.paused {
            vm.client().resume()?;
        }
        writeln!(output, "{}", vm.directory().name())?;
        Ok(())
    }
}

/// Returns an absolute path, because the VM process has another working directory.
pub(super) fn absolute(path: &Path) -> Result<PathBuf, Failure> {
    path::absolute(path).map_err(|error| host_failure("to resolve a path", &error))
}
