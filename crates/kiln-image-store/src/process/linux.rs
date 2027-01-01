//! The confinement of the process on Linux.

use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsFd, AsRawFd, RawFd};
use std::os::unix::fs::FileExt;

use kiln_confinement::{Confinement, FileAccess, ThreadKind};
use rustix::fs::{MemfdFlags, memfd_create};
use rustix::process::{Pid, Resource, Signal, getppid, set_parent_process_death_signal};
use rustix::thread::{CapabilitySet, CapabilitySets, set_capabilities};

use super::{MEMORY, Task, limit};

/// The files that the C library reads to resolve the name of a host.
const RESOLVER_FILES: [&str; 2] = ["/etc/hosts", "/etc/resolv.conf"];

/// A result that a process returns in memory, because it must not reach a disk.
#[derive(Debug)]
pub(crate) struct ResultMemory {
    /// A file that exists only in memory.
    file: File,
    /// The maximum size that is read, in bytes.
    max_size: u64,
}

impl ResultMemory {
    /// Creates empty memory. A result with more than `max_size` bytes is cut off.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot provide the memory.
    pub(crate) fn new(max_size: u64) -> io::Result<Self> {
        let file = memfd_create("kiln-download", MemfdFlags::CLOEXEC)?.into();
        Ok(Self { file, max_size })
    }

    /// Returns the open file that the process needs.
    #[expect(clippy::unnecessary_wraps, reason = "macOS needs no open file")]
    pub(crate) fn descriptor(&self) -> Option<RawFd> {
        Some(self.file.as_raw_fd())
    }

    /// Writes the result, in the process.
    pub(crate) fn write(&mut self, result: &[u8]) -> io::Result<()> {
        self.file.write_all_at(result, 0)
    }

    /// Reads the result after the end of the process.
    pub(crate) fn read(&self) -> io::Result<Vec<u8>> {
        let mut result = Vec::new();
        (&self.file).take(self.max_size).read_to_end(&mut result)?;
        Ok(result)
    }
}

/// Returns false, because the kernel enforces the limit.
pub(super) fn exceeds_memory(_child: Pid) -> bool {
    false
}

/// Confines this process permanently, and ends it together with its parent.
pub(super) fn confine(task: Task, parent: Pid) -> io::Result<()> {
    // The name is only for tools such as `ps`.
    let _ = rustix::thread::set_name(c"kiln-image");
    limit(Resource::Data, MEMORY.as_u64(), MEMORY.as_u64())?;
    set_capabilities(
        None,
        CapabilitySets {
            effective: CapabilitySet::empty(),
            permitted: CapabilitySet::empty(),
            inheritable: CapabilitySet::empty(),
        },
    )?;
    set_parent_process_death_signal(Some(Signal::KILL))?;
    if getppid() != Some(parent) {
        return Err(io::Error::other("the parent process has ended"));
    }
    Ok(confinement(task)?.apply()?)
}

/// Returns the rules for the process.
fn confinement(task: Task) -> io::Result<Confinement> {
    if task == Task::Conversion {
        return Ok(Confinement::new(ThreadKind::ImageConverter)?);
    }
    let mut confinement = Confinement::new(ThreadKind::ImageDownloader)?;
    for path in RESOLVER_FILES {
        match File::open(path) {
            Ok(file) => {
                confinement = confinement.allow_files(FileAccess::SingleFile, file.as_fd())?;
            }
            // The C library has default values.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(confinement)
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::process::Command;

    use kiln_test_process::in_own_process;

    use super::super::tests::{run, run_task};
    use super::*;
    use crate::error::StoreError;

    /// The C library needs these files to connect to a registry by name.
    #[test]
    fn a_download_reads_no_files_but_those_for_names_of_hosts() {
        in_own_process(|| {
            let work = || {
                for path in RESOLVER_FILES {
                    // `io::read_to_string` would also request the size, which the process may not
                    // do.
                    let read = |mut file: File| file.read(&mut [0; 4096]);
                    let error = File::open(path).and_then(read).err();
                    let is_unexpected =
                        error.filter(|error| error.kind() != io::ErrorKind::NotFound);
                    assert!(is_unexpected.is_none(), "{path}: {is_unexpected:?}");
                }
                let error = File::open("/etc/passwd").unwrap_err();
                assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
                Ok(())
            };
            run_task(Task::Download, work).unwrap();
        });
    }

    /// An image could exploit a bug in the decompression.
    #[test]
    fn a_forbidden_action_ends_the_process() {
        in_own_process(|| {
            let actions: [fn(); 3] = [
                || drop(File::open("/dev/null")),
                || drop(TcpListener::bind("127.0.0.1:0")),
                || drop(Command::new("/bin/true").status()),
            ];
            for action in actions {
                let work = || {
                    action();
                    Ok(())
                };
                let error = run(work).unwrap_err();
                let is_violation =
                    matches!(&error, StoreError::Crashed { end, .. } if end == "SIGSYS");
                assert!(is_violation, "{error:?}");
            }
        });
    }

    #[test]
    fn the_memory_has_a_limit() {
        in_own_process(|| {
            let work = || {
                let size = MEMORY.as_usize();
                let mut memory: Vec<u8> = Vec::new();
                assert!(memory.try_reserve_exact(size).is_err());
                memory.try_reserve_exact(size / 2).unwrap();
                Ok(())
            };
            run(work).unwrap();
        });
    }
}
