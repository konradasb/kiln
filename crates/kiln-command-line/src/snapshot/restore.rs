//! `kiln snapshot restore`: restores a snapshot as a new background VM.

use std::io::Write;
use std::num::NonZeroU32;
use std::path::{self, Path, PathBuf};

use clap::{Args, ValueEnum};
use kiln_sdk::Error as ClientError;
use kiln_spec::{
    LayerServerSpec, MemoryLoad, MemorySource, OnDiskTimeout, SavedClock, SavedMemory,
    descriptor_in,
};

use super::source::SnapshotSource;
use crate::Error;
use crate::background::BackgroundVm;
use crate::failure::{Failure, host_failure};
use crate::override_flags::OverrideFlags;
use crate::removable::Removable;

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
  kiln snapshot restore --disk-server /run/disks.sock web.snapshot
  kiln snapshot restore - < web.stream
  kiln snapshot restore --file web/state=/dev/fd/5 --file web/memory=/dev/fd/6 web 5<state 6<memory

The command prints the name of the new VM. By default, the VM uses the host resources of the saved
VM, such as its tap devices and disk files. Flags replace these resources, but cannot change what
the guest sees. The content of each disk must be the same as when the snapshot was created. If the
snapshot contains the writes to a disk, choose a new overlay for the disk:
--disk disk0=overlay=new.overlay or --disk disk0=temporary_overlay=/var/tmp. The root disk of a VM
from a container image gets a new overlay by itself.

An incremental snapshot requires all its ancestors up to a full snapshot. Name each with --parent,
in any order. `kiln snapshot inspect` prints the ID of a snapshot and of its parent.

A snapshot can be restored any number of times. The VM reads memory and disks from the snapshot
while it runs, so do not change the files. With --load eager, this applies only to the disks.

Memory and disks can also come from programs that you provide: a memory server and a disk server.
With both, the directories need only the file `state`. The disk server receives the names
`ID/disk-DISK`, where ID is the ID of a snapshot. The VM needs these files as long as it exists, and
so do its later snapshots.

If you have no permission to read the snapshot, another program can open its files and start this
command. --file names each open file, which must be open for reading only.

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
    /// Inherited open file in place of a file of the snapshot or of a parent, such as
    /// web.snapshot/memory=/dev/fd/5. Can be repeated.
    #[arg(long = "file", value_name = "PATH=/dev/fd/N", value_parser = parse_file)]
    files: Vec<(PathBuf, PathBuf)>,
    /// Load the memory from the memory server at this Unix socket. /dev/fd/N is an inherited
    /// connection.
    #[arg(long, value_name = "SOCKET")]
    memory_server: Option<PathBuf>,
    /// Time limit for each response of the memory server, in seconds. Kiln then stops the VM
    /// [default: 60].
    #[arg(long, value_name = "SECONDS", requires = "memory_server")]
    memory_timeout: Option<NonZeroU32>,
    /// Read the disks in the snapshot from the disk server at this Unix socket, on demand.
    #[arg(long, value_name = "SOCKET")]
    disk_server: Option<PathBuf>,
    /// Time limit for each read from the disk server, in seconds [default: 60].
    #[arg(long, value_name = "SECONDS", requires = "disk_server")]
    disk_timeout: Option<NonZeroU32>,
    /// Action if a read from the disk server exceeds the time limit: `fail` returns an I/O error to
    /// the guest, and `stop` stops the VM [default: fail].
    #[arg(long, value_enum, value_name = "ACTION", requires = "disk_server")]
    on_disk_timeout: Option<OnTimeout>,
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

/// The action if a read from the disk server exceeds the time limit.
#[derive(Clone, Copy, Debug, ValueEnum)]
enum OnTimeout {
    /// The read fails.
    Fail,
    /// The VM stops.
    Stop,
}

impl From<OnTimeout> for OnDiskTimeout {
    fn from(action: OnTimeout) -> Self {
        match action {
            OnTimeout::Fail => Self::Fail,
            OnTimeout::Stop => Self::Stop,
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
            timeout_ms: self.memory_timeout.map(milliseconds),
        })
    }

    /// Returns the server for the disks, if there is one.
    fn disk_server(&self) -> Result<Option<LayerServerSpec>, Error> {
        let Some(socket) = &self.disk_server else {
            return Ok(None);
        };
        Ok(Some(LayerServerSpec {
            socket: absolute(socket)?,
            timeout_ms: self.disk_timeout.map(milliseconds),
            on_timeout: self.on_disk_timeout.map_or_default(OnDiskTimeout::from),
        }))
    }

    /// Opens the snapshot.
    fn source(&self) -> Result<SnapshotSource, Failure> {
        if self.files.is_empty() {
            return SnapshotSource::open(&self.snapshot);
        }
        let files = self.files.iter();
        let files = files.map(|(path, file)| Ok((absolute(path)?, file.clone())));
        SnapshotSource::open_directory(&self.snapshot, files.collect::<Result<_, Failure>>()?)
    }

    /// Restores the VM, and prints its name.
    pub(super) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        let parents = self.parents.iter().map(|parent| absolute(parent));
        let vm = BackgroundVm::restore(
            self.source()?,
            parents.collect::<Result<_, _>>()?,
            self.overrides.overrides()?,
            self.memory()?,
            self.disk_server()?,
            self.clock.into(),
        )?;
        if !self.paused {
            resume_or_remove(&vm)?;
        }
        writeln!(output, "{}", vm.directory().name())?;
        Ok(())
    }
}

/// Resumes a restored VM. If the guest cannot run, removes the VM, like every other failed restore.
fn resume_or_remove(vm: &BackgroundVm) -> Result<(), Failure> {
    let Err(failure) = vm.client().resume() else {
        return Ok(());
    };
    // The VM can have stopped by itself, for example because its memory server has failed.
    let stop = vm.vm().ok().and_then(|vm| vm.stop);
    let cause = stop.and_then(|stop| stop.problem);
    if let Err(failure) = vm.remove(Removable::Any) {
        log::warn!("cannot remove the VM: {}", failure.detail);
    }
    Err(cause.map_or(failure, |problem| {
        ClientError::Problem(Box::new(problem)).into()
    }))
}

/// Parses the path of a file in a snapshot, and the open file that replaces it.
fn parse_file(text: &str) -> Result<(PathBuf, PathBuf), String> {
    let parts = text.rsplit_once('=');
    let (path, file) = parts
        .filter(|(path, file)| !path.is_empty() && descriptor_in(file).is_some())
        .ok_or_else(|| {
            format!(
                "expected a file of a snapshot and an open file, such as \
                 web.snapshot/memory=/dev/fd/5, not {text}"
            )
        })?;
    Ok((path.into(), file.into()))
}

/// Converts a number of seconds to milliseconds.
fn milliseconds(seconds: NonZeroU32) -> NonZeroU32 {
    seconds.saturating_mul(MILLISECONDS)
}

/// Returns an absolute path, because the VM process has another working directory.
pub(super) fn absolute(path: &Path) -> Result<PathBuf, Failure> {
    path::absolute(path).map_err(|error| host_failure("to resolve a path", &error))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_replaced_by_an_open_one() {
        let expected = |path: &str, file: &str| Ok((path.into(), file.into()));
        assert_eq!(
            parse_file("a/state=/dev/fd/5"),
            expected("a/state", "/dev/fd/5")
        );
        assert_eq!(
            parse_file("a=b/disk-c=/dev/fd/5"),
            expected("a=b/disk-c", "/dev/fd/5")
        );
        for text in [
            "a/state",
            "=/dev/fd/5",
            "a/state=5",
            "a/state=/dev/fd/5/state",
        ] {
            let error = parse_file(text).unwrap_err();
            assert!(error.ends_with(text), "{error}");
        }
    }
}
