//! The confined processes that download, decompress and convert images.
//!
//! Each process is a fork and not a separate program, so there is no second program to install or
//! to find. It receives open files and returns only an exit code and, on failure, a message. If a
//! layer exploits a bug in the decompression, the attacker controls a process that can change the
//! new disk and nothing else. The network and the credentials for a registry exist only in the
//! process of a download, which decompresses nothing.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, AsRawFd, OwnedFd, RawFd};
use std::time::Duration;

use kiln_confinement::{Confinement, FileAccess, ThreadKind};
use kiln_units::ByteSize;
use nix::sys::signal::{SigSet, SigmaskHow, Signal as NixSignal};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{MemfdFlags, memfd_create};
use rustix::io::Errno;
use rustix::pipe::{PipeFlags, pipe_with};
use rustix::process::{
    Pid, PidfdFlags, Resource, Rlimit, Signal, WaitOptions, WaitStatus, getpid, getppid,
    kill_process, pidfd_open, set_parent_process_death_signal, setrlimit, waitpid,
};
use rustix::stdio::{dup2_stderr, dup2_stdin, dup2_stdout};
use rustix::thread::{CapabilitySet, CapabilitySets, set_capabilities};

use crate::error::StoreError;

/// The maximum CPU time of all threads of the process together. The conversion of an image with
/// 1 GiB takes a few seconds.
pub(crate) const CPU_TIME: Duration = Duration::from_mins(60);

/// The seconds between the signal for the end of the CPU time, which the process could ignore, and
/// the one that kills it. Only the first signal has a clear meaning for the parent.
const CPU_TIME_RESERVE: u64 = 10;

/// The maximum memory of the process. The limits of `kiln-oci-image` add up to less.
pub(crate) const MEMORY: ByteSize = ByteSize::from_gib(2);

/// The maximum size of a file that the process writes. An invalid size could otherwise occupy the
/// whole storage of the host.
const FILE_SIZE: ByteSize = ByteSize::from_gib(1100);

/// The interval between two checks whether the result is still wanted.
const INTERVAL: Duration = Duration::from_millis(100);

/// The maximum length of a message from the process, in bytes.
const MAX_MESSAGE: usize = 4096;

/// The exit code for work that was successful.
const DONE: u8 = 0;

/// The exit code for a refused image.
const REFUSED: u8 = 1;

/// The exit code for a file that cannot be written.
const NOT_WRITTEN: u8 = 2;

/// The exit code for a process that could not be confined.
const NOT_CONFINED: u8 = 3;

/// The files that the C library reads to resolve the name of a host.
const RESOLVER_FILES: [&str; 2] = ["/etc/hosts", "/etc/resolv.conf"];

/// The kind of work in a confined process.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Task {
    /// The process uses only open files.
    Conversion,
    /// The process also connects to servers.
    Download,
}

impl Task {
    /// Returns the rules for the process.
    fn confinement(self) -> io::Result<Confinement> {
        if self == Self::Conversion {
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
}

/// Checks that this system can convert images.
///
/// # Errors
///
/// Never fails on Linux.
pub fn require_support() -> Result<(), StoreError> {
    Ok(())
}

/// Creates a file for the result of a process that must not reach a disk.
///
/// # Errors
///
/// Fails if the host cannot provide the file.
pub(crate) fn file_in_memory() -> io::Result<File> {
    Ok(memfd_create("kiln-download", MemfdFlags::CLOEXEC)?.into())
}

/// Runs `work` in a new process that can only use the open files `kept`. `is_wanted` is called
/// regularly, and cancels the work when it returns false.
///
/// This process must not have other threads.
///
/// # Errors
///
/// Fails if the process cannot be created or confined, if `work` fails, or if the process is
/// killed.
pub(crate) fn run_confined(
    task: Task,
    kept: &[RawFd],
    work: impl FnOnce() -> Result<(), StoreError>,
    is_wanted: &dyn Fn() -> bool,
) -> Result<(), StoreError> {
    if kiln_fork::has_other_threads().map_err(StoreError::Process)? {
        let error = io::Error::other("this process has several threads");
        return Err(StoreError::Process(error));
    }
    // SAFETY: this process has no other thread, as the check above shows, and only this thread
    // could start one.
    unsafe { run_in_fork(task, kept, CPU_TIME, work, is_wanted) }
}

/// Runs `work` as [`run_confined`] does, without the check for other threads.
///
/// # Safety
///
/// Either this process has no other threads, or `work` uses nothing that belongs to another thread,
/// does not wait for a lock that another thread can hold, and starts no threads.
unsafe fn run_in_fork(
    task: Task,
    kept: &[RawFd],
    cpu_time: Duration,
    work: impl FnOnce() -> Result<(), StoreError>,
    is_wanted: &dyn Fn() -> bool,
) -> Result<(), StoreError> {
    let refused = |error: Errno| StoreError::Process(error.into());
    let (messages, sender) = pipe_with(PipeFlags::CLOEXEC).map_err(refused)?;
    let mut descriptors = kept.to_vec();
    descriptors.push(sender.as_raw_fd());
    let parent = getpid();
    let child = || {
        let mut sender = File::from(sender);
        let (code, message) = match confine(task, parent, cpu_time, &sender) {
            Err(error) => (NOT_CONFINED, error.to_string()),
            Ok(()) => match work() {
                Ok(()) => return DONE,
                Err(StoreError::Image(error)) if error.is_storage_failure() => {
                    (NOT_WRITTEN, error.to_string())
                }
                Err(error) => (REFUSED, error.to_string()),
            },
        };
        // The exit code is the more important part of the result.
        let _ = sender.write_all(message.as_bytes());
        code
    };
    // SAFETY: the child uses only the files in `descriptors`. The caller guarantees the rest.
    let child = unsafe { kiln_fork::fork(&descriptors, child) }.map_err(StoreError::Process)?;
    let process = pidfd_open(child, PidfdFlags::empty()).map_err(refused);
    let message = process.and_then(|process| wait_for_end(&process, messages, is_wanted));
    if message.is_err() {
        // The process can only have ended already, and remains as a zombie until the next step.
        let _ = kill_process(child, Signal::KILL);
    }
    let status = wait(child).map_err(refused)?;
    result(status, &message?)
}

/// Confines the new process permanently.
fn confine(task: Task, parent: Pid, cpu_time: Duration, messages: &File) -> io::Result<()> {
    // An attacker could otherwise control the terminal of the user. The report of a crash also
    // belongs to the message.
    dup2_stdin(messages)?;
    dup2_stdout(messages)?;
    dup2_stderr(messages)?;
    // A signal for the group of processes, such as Ctrl-C, ends the parent, which then ends this
    // process. The signal for the end of the CPU time stays active.
    let mut signals = SigSet::all();
    signals.remove(NixSignal::SIGXCPU);
    signals.thread_swap_mask(SigmaskHow::SIG_SETMASK)?;
    // The name is only for tools such as `ps`.
    let _ = rustix::thread::set_name(c"kiln-image");
    let cpu_time = cpu_time.as_secs();
    limit(
        Resource::Cpu,
        cpu_time,
        cpu_time.saturating_add(CPU_TIME_RESERVE),
    )?;
    limit(Resource::Data, MEMORY.as_u64(), MEMORY.as_u64())?;
    limit(Resource::Fsize, FILE_SIZE.as_u64(), FILE_SIZE.as_u64())?;
    limit(Resource::Core, 0, 0)?;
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
    Ok(task.confinement()?.apply()?)
}

/// Sets the soft and the hard limit of a resource, unless the user already has a lower one.
fn limit(resource: Resource, soft: u64, hard: u64) -> io::Result<()> {
    let limit = Rlimit {
        current: Some(soft),
        maximum: Some(hard),
    };
    match setrlimit(resource, limit) {
        Ok(()) | Err(Errno::PERM) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Waits until the process has ended. Returns its message, and fails if the result is no longer
/// wanted.
///
/// An attacker can control the process. It must neither block this function, for example by closing
/// the pipe, nor fill the memory.
fn wait_for_end(
    process: &OwnedFd,
    messages: OwnedFd,
    is_wanted: &dyn Fn() -> bool,
) -> Result<Vec<u8>, StoreError> {
    let interval = Timespec::try_from(INTERVAL).ok();
    let mut messages = Some(File::from(messages));
    let mut message = Vec::new();
    loop {
        if !is_wanted() {
            return Err(StoreError::Cancelled);
        }
        let mut files = vec![PollFd::new(process, PollFlags::IN)];
        let pipe = messages.as_ref();
        files.extend(pipe.map(|file| PollFd::new(file, PollFlags::IN)));
        match poll(&mut files, interval.as_ref()) {
            Ok(_) | Err(Errno::INTR) => {}
            Err(error) => return Err(StoreError::Process(error.into())),
        }
        let is_ready = |file: &PollFd<'_>| !file.revents().is_empty();
        let has_ended = files.first().is_some_and(is_ready);
        let has_message = files.get(1).is_some_and(is_ready);
        if let Some(file) = messages.as_mut().filter(|_| has_message) {
            let mut part = [0; MAX_MESSAGE];
            let count = file.read(&mut part).unwrap_or_default();
            // The rest of a long message is discarded.
            let free = MAX_MESSAGE.saturating_sub(message.len());
            message.extend(part.iter().take(count.min(free)));
            if count == 0 {
                messages = None;
            }
        } else if has_ended {
            return Ok(message);
        }
    }
}

/// Waits for the end of the process, and returns its status.
fn wait(child: Pid) -> Result<WaitStatus, Errno> {
    loop {
        match waitpid(Some(child), WaitOptions::empty()) {
            Ok(Some((_, status))) => return Ok(status),
            Ok(None) | Err(Errno::INTR) => {}
            Err(error) => return Err(error),
        }
    }
}

/// Returns the result of a process.
fn result(status: WaitStatus, message: &[u8]) -> Result<(), StoreError> {
    let message = String::from_utf8_lossy(message).trim_end().to_owned();
    let code = status
        .exit_status()
        .and_then(|code| u8::try_from(code).ok());
    let signal = status.terminating_signal().map(NixSignal::try_from);
    Err(match (code, signal) {
        (Some(DONE), _) => return Ok(()),
        (Some(REFUSED), _) => StoreError::Refused(message),
        (Some(NOT_WRITTEN), _) => StoreError::NotWritten(message),
        (Some(NOT_CONFINED), _) => StoreError::Process(io::Error::other(message)),
        (_, Some(Ok(NixSignal::SIGXCPU))) => StoreError::TooLong,
        (_, Some(Ok(NixSignal::SIGKILL))) => StoreError::Killed,
        // A forbidden system call causes SIGSYS. The abort after a failed allocation needs one too.
        (_, Some(Ok(signal))) => StoreError::Crashed {
            end: signal.to_string(),
            message,
        },
        _ => StoreError::Crashed {
            end: format!("{status:?}"),
            message,
        },
    })
}

#[cfg(test)]
mod tests;
