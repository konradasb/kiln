//! Limits for the disk space that build output occupies.
//!
//! Cargo never removes outdated artifacts, so its output grows with every change of the sources. A
//! full disk stops more than the build: programs of the user and virtual machines on the same disk
//! lose data. Each task that builds therefore first removes the largest outputs if they exceed a
//! limit or if space is short. Cargo builds them again from the sources.
//!
//! A task uses its programs long after Cargo has built them, for example until it has copied them
//! to a host. Each task therefore holds a shared lock until its end, and only a task that is alone
//! removes outputs.

use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use thiserror::Error;

use crate::process::{self, ProcessError};

/// The number of KiB in a GiB.
const KIB_PER_GIB: u64 = 1 << 20;

/// The maximum size of one output directory. A complete build of all tests needs 3.6 GiB.
const MAX_OUTPUT_KIB: u64 = 10 * KIB_PER_GIB;

/// The free space below which outputs are removed, even if they are small.
const LOW_SPACE_KIB: u64 = 15 * KIB_PER_GIB;

/// The free space without which no task starts.
const MIN_SPACE_KIB: u64 = 5 * KIB_PER_GIB;

/// The lock file of all tasks that build, relative to the workspace root. It is outside of
/// `target`, which `cargo clean` removes.
const LOCK_FILE: &str = ".lab/build-output.lock";

/// The beginning of the names of Cargo's lock files.
const LOCK_PREFIX: &str = ".cargo-";

/// The number of directory levels in `target` above an output directory, as in
/// `check/lints/x86_64-unknown-linux-musl/debug`.
const MAX_DEPTH: usize = 4;

/// The error of a task that found too little space.
#[derive(Debug, Error)]
pub(crate) enum SpaceError {
    /// The disk remains too full for a build.
    #[error(
        "the disk has only {free_gib} GiB of free space, and a build needs at least {} GiB: remove \
         files that you do not need{}",
        MIN_SPACE_KIB / KIB_PER_GIB,
        if *.is_shared { ", or wait for the other task that uses the build output" } else { "" }
    )]
    DiskFull {
        /// The free space.
        free_gib: u64,
        /// Whether outputs were kept for another task.
        is_shared: bool,
    },
    /// The lock file cannot be used.
    #[error("cannot lock {}: {source}", path.display())]
    Lock {
        /// The lock file.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// The free space or the size of a directory is unknown.
    #[error(transparent)]
    Process(#[from] ProcessError),
    /// The output of `df` or `du` is not as expected.
    #[error("cannot read a size from the output of `{program}`: {output:?}")]
    UnknownSize {
        /// The program.
        program: &'static str,
        /// Its output.
        output: String,
    },
    /// An output cannot be removed.
    #[error("cannot remove outdated build output from {}: {source}", directory.display())]
    Remove {
        /// The output directory.
        directory: PathBuf,
        /// The cause.
        source: io::Error,
    },
}

/// The use of the build output by a task. No other task removes outputs until it is dropped.
#[derive(Debug)]
pub(crate) struct OutputUse {
    /// The lock file, with a shared lock.
    _lock: File,
}

/// Removes build output if it is too large or if space is short, unless another task is using it.
/// The caller can then use the build output until it drops the returned value.
///
/// # Errors
///
/// Fails if the disk remains too full for a build.
pub(crate) fn make_room() -> Result<OutputUse, SpaceError> {
    let root = process::workspace_root();
    let path = root.join(LOCK_FILE);
    let lock_error = |source| SpaceError::Lock {
        path: path.clone(),
        source,
    };
    let lock = open_lock(&path).map_err(lock_error)?;
    let is_alone = try_lock_alone(&lock).map_err(lock_error)?;
    if is_alone {
        remove_excess(root)?;
        lock.unlock().map_err(lock_error)?;
    }
    lock_shared(&lock, || {
        println!("waiting for another task, which is removing outdated build output");
    })
    .map_err(lock_error)?;
    let free = free_kib(root)?;
    if free < MIN_SPACE_KIB {
        return Err(SpaceError::DiskFull {
            free_gib: free / KIB_PER_GIB,
            is_shared: !is_alone,
        });
    }
    if !is_alone && free < LOW_SPACE_KIB {
        println!("kept outdated build output, because another task is using it");
    }
    Ok(OutputUse { _lock: lock })
}

/// Opens a lock file, and creates it if it does not exist.
fn open_lock(path: &Path) -> io::Result<File> {
    if let Some(directory) = path.parent() {
        fs::create_dir_all(directory)?;
    }
    File::create(path)
}

/// Locks a file exclusively, and returns whether this succeeded. It fails while another task holds
/// a lock of any kind.
fn try_lock_alone(lock: &File) -> io::Result<bool> {
    match lock.try_lock() {
        Ok(()) => Ok(true),
        Err(TryLockError::WouldBlock) => Ok(false),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

/// Locks a file together with other tasks. Calls `on_wait` if a task has locked it exclusively.
fn lock_shared(lock: &File, on_wait: impl FnOnce()) -> io::Result<()> {
    match lock.try_lock_shared() {
        Err(TryLockError::WouldBlock) => {
            on_wait();
            lock.lock_shared()
        }
        Err(TryLockError::Error(error)) => Err(error),
        Ok(()) => Ok(()),
    }
}

/// Removes the largest outputs until neither limit is exceeded.
fn remove_excess(root: &Path) -> Result<(), SpaceError> {
    let own_program = std::env::current_exe().unwrap_or_default();
    let mut outputs = Vec::new();
    for directory in output_directories(&root.join("target"), MAX_DEPTH) {
        // This program would remove itself.
        if !own_program.starts_with(&directory) {
            outputs.push((size_kib(&directory)?, directory));
        }
    }
    outputs.sort_unstable();
    for (size, directory) in outputs.into_iter().rev() {
        if size <= MAX_OUTPUT_KIB && free_kib(root)? >= LOW_SPACE_KIB {
            break;
        }
        let removal = remove_content(&directory).map_err(|source| SpaceError::Remove {
            directory: directory.clone(),
            source,
        })?;
        let name = directory.strip_prefix(root).unwrap_or(&directory).display();
        match removal {
            Removal::Done => println!("removed {} GiB from {name}", size / KIB_PER_GIB),
            Removal::InUse => println!("kept {name}, which another build is using"),
        }
    }
    Ok(())
}

/// Returns the directories below `directory` in which Cargo builds, down to `depth` levels. Cargo
/// has a lock file in each.
fn output_directories(directory: &Path, depth: usize) -> Vec<PathBuf> {
    if directory.join(".cargo-lock").exists() {
        return vec![directory.to_owned()];
    }
    // The directory does not exist before the first build.
    let Some((entries, depth)) = fs::read_dir(directory).ok().zip(depth.checked_sub(1)) else {
        return Vec::new();
    };
    let entries = entries.flatten().filter(|entry| {
        let kind = entry.file_type();
        kind.is_ok_and(|kind| kind.is_dir())
    });
    let outputs = entries.flat_map(|entry| output_directories(&entry.path(), depth));
    outputs.collect()
}

/// What happened to an output directory.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Removal {
    /// The content was removed.
    Done,
    /// Cargo is building in the directory, so nothing was removed.
    InUse,
}

/// Removes the content of an output directory, unless Cargo is using it. The lock files remain,
/// because another Cargo process may already be waiting for them.
fn remove_content(directory: &Path) -> io::Result<Removal> {
    let entries: Vec<_> = fs::read_dir(directory)?.collect::<Result<_, _>>()?;
    let (locks, artifacts): (Vec<_>, Vec<_>) = entries.iter().partition(|entry| {
        let name = entry.file_name();
        name.to_string_lossy().starts_with(LOCK_PREFIX)
    });
    // The locks are held until the end of this function.
    let mut held = Vec::new();
    for lock in locks {
        let file = File::open(lock.path())?;
        match file.try_lock() {
            Ok(()) => held.push(file),
            Err(TryLockError::WouldBlock) => return Ok(Removal::InUse),
            Err(TryLockError::Error(error)) => return Err(error),
        }
    }
    for artifact in artifacts {
        if artifact.file_type()?.is_dir() {
            fs::remove_dir_all(artifact.path())?;
        } else {
            fs::remove_file(artifact.path())?;
        }
    }
    Ok(Removal::Done)
}

/// Returns the disk space that a directory occupies.
fn size_kib(directory: &Path) -> Result<u64, SpaceError> {
    // A parallel build can remove files while `du` reads them, which is not an error here.
    let script = r#"du -sk "$1" 2>/dev/null || true"#;
    let mut command = Command::new("sh");
    let output = process::output(command.args(["-c", script, "du"]).arg(directory))?;
    let size = output.split_whitespace().next();
    let size = size.and_then(|size| size.parse().ok());
    size.ok_or(SpaceError::UnknownSize {
        program: "du",
        output,
    })
}

/// Returns the free space on the disk that contains a directory.
fn free_kib(directory: &Path) -> Result<u64, SpaceError> {
    let output = process::output(Command::new("df").arg("-Pk").arg(directory))?;
    available_kib(&output).ok_or(SpaceError::UnknownSize {
        program: "df",
        output,
    })
}

/// Reads the fourth column of the last line, which POSIX specifies for `df -Pk`. The columns are
/// counted from the one with a percent sign, because the first column can contain spaces.
fn available_kib(output: &str) -> Option<u64> {
    let columns: Vec<_> = output.lines().last()?.split_whitespace().collect();
    let used = columns.iter().rposition(|column| column.ends_with('%'))?;
    columns.get(used.checked_sub(1)?)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A directory that is removed at the end of a test.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let name = format!("kiln-build-output-{name}-{}", std::process::id());
            let path = std::env::temp_dir().join(name);
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        /// Creates an output directory with a program and a build script.
        fn output(&self, path: &str) -> PathBuf {
            let directory = self.0.join(path);
            fs::create_dir_all(directory.join("build/one")).unwrap();
            for name in [".cargo-lock", ".cargo-build-lock", "kiln", "build/one/out"] {
                fs::write(directory.join(name), "x").unwrap();
            }
            directory
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn output_is_removed_except_for_the_locks() {
        let scratch = Scratch::new("removal");
        let debug = scratch.output("debug");
        assert_eq!(remove_content(&debug).unwrap(), Removal::Done);
        let left = fs::read_dir(&debug).unwrap();
        let mut left: Vec<_> = left.map(|entry| entry.unwrap().file_name()).collect();
        left.sort();
        assert_eq!(left, [".cargo-build-lock", ".cargo-lock"]);
    }

    #[test]
    fn output_that_cargo_is_using_stays() {
        let scratch = Scratch::new("in-use");
        let debug = scratch.output("debug");
        let lock = File::open(debug.join(".cargo-build-lock")).unwrap();
        lock.lock().unwrap();
        assert_eq!(remove_content(&debug).unwrap(), Removal::InUse);
        assert!(debug.join("kiln").exists());
    }

    #[test]
    fn only_a_task_that_is_alone_removes_output() {
        let scratch = Scratch::new("lock");
        let path = scratch.0.join(".lab/lock");
        let [running, new] = [(); 2].map(|()| open_lock(&path).unwrap());
        lock_shared(&running, || panic!("nothing holds the lock")).unwrap();
        assert!(!try_lock_alone(&new).unwrap());
        // Both tasks can build at the same time.
        lock_shared(&new, || panic!("no task is removing outputs")).unwrap();
        // A program that another test is starting inherits the file, so closing it is not enough.
        running.unlock().unwrap();
        new.unlock().unwrap();
        assert!(try_lock_alone(&new).unwrap());
    }

    #[test]
    fn a_new_task_waits_for_the_removal() {
        let scratch = Scratch::new("wait");
        let path = scratch.0.join("lock");
        let mut removing = Some(open_lock(&path).unwrap());
        assert!(try_lock_alone(removing.as_ref().unwrap()).unwrap());
        let new = open_lock(&path).unwrap();
        lock_shared(&new, || drop(removing.take())).unwrap();
        assert!(removing.is_none());
    }

    #[test]
    fn every_output_directory_is_found() {
        let scratch = Scratch::new("search");
        let mut expected = ["debug", "a-target/release", "check/lints/a-target/debug"]
            .map(|path| scratch.output(path));
        expected.sort();
        fs::create_dir(scratch.0.join("doc")).unwrap();
        let mut found = output_directories(&scratch.0, MAX_DEPTH);
        found.sort();
        assert_eq!(found, expected);
        let missing = scratch.0.join("missing");
        assert_eq!(
            output_directories(&missing, MAX_DEPTH),
            Vec::<PathBuf>::new()
        );
    }

    #[test]
    fn the_free_space_is_read_from_df() {
        let output = "Filesystem 1024-blocks Used Available Capacity Mounted on\n\
                      map auto home 482797652 410000000 47000000 90% /Volumes/My Disk\n";
        assert_eq!(available_kib(output), Some(47_000_000));
        assert_eq!(available_kib("Filesystem\n"), None);
        assert!(free_kib(process::workspace_root()).unwrap() > 0);
        let sources = process::workspace_root().join("crates/xtask");
        assert!(size_kib(&sources).unwrap() > 0);
    }
}
