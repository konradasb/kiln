//! Background processes that wait for a VM: from another host, or from a client of the API.
//!
//! Such a process has the directory of its future VM from the start, so commands on this host can
//! use the name of the VM as soon as the VM exists.

use std::io::ErrorKind;
use std::os::unix::net::UnixStream;

use kiln_error_codes::ErrorCode;
use kiln_sdk::Error as ClientError;
use kiln_unix_socket::{connect_now, process_of_peer};
use rustix::io::Errno;
use rustix::process::{Pid, Signal, kill_process};

use super::BackgroundVm;
use crate::deferred_signals::DeferredSignals;
use crate::diagnostics::tell;
use crate::failure::{Failure, host_failure};
use crate::runtime_directory::RuntimeDirectory;

/// A process that waits for its VM.
#[derive(Debug)]
pub(crate) struct WaitingProcess {
    /// The name of the future VM.
    pub(crate) name: String,
    /// The process ID.
    pub(crate) id: Pid,
}

impl BackgroundVm {
    /// Starts a process that waits for a VM, and reserves the name of the VM. After a signal such
    /// as Ctrl-C, neither the process nor its directory remains.
    pub(crate) fn wait_for(name: &str) -> Result<Self, Failure> {
        kiln_spec::check_name(name)?;
        let signals = DeferredSignals::block()?;
        let claim = RuntimeDirectory::of_user().vm(name).claim()?;
        claim.directory().mark_as_waiting()?;
        let vm = Self::new(claim.directory().clone());
        let mut started = vm.launch_process(claim.lock(), None)?;
        if !signals.are_absent() {
            let _ = started.kill();
            let _ = started.wait();
            return Err(ClientError::Cancelled.into());
        }
        Ok(Self::new(claim.keep()))
    }

    /// Returns the processes of the current user that wait for a VM. A process that accepts no
    /// connection is skipped with a warning.
    pub(crate) fn all_waiting() -> Result<Vec<WaitingProcess>, Failure> {
        let directories = RuntimeDirectory::of_user().waiting()?;
        let vms = directories.into_iter().map(Self::new);
        let processes = vms.filter_map(|vm| {
            let id = vm.process().unwrap_or_else(|failure| {
                tell(format_args!("warning: {}", failure.detail));
                None
            })?;
            let name = vm.directory.name().to_owned();
            Some(WaitingProcess { name, id })
        });
        Ok(processes.collect())
    }

    /// Returns whether the VM has not arrived yet.
    pub(crate) fn is_waiting(&self) -> bool {
        self.directory.is_waiting()
    }

    /// Fails if the VM has not arrived yet.
    pub(crate) fn check_that_it_has_arrived(&self) -> Result<(), Failure> {
        if !self.is_waiting() {
            return Ok(());
        }
        let name = self.directory.name();
        Err(Failure {
            code: ErrorCode::VmNotFound,
            detail: format!("the process `{name}` is still waiting for its VM"),
            fix: Some(format!(
                "migrate or create the VM, or end the process with `kiln rm {name}`"
            )),
        })
    }

    /// Kills the process that waits for the VM. If the VM is just arriving, it stays on its source,
    /// which pauses it if this process had already received the release.
    pub(super) fn end_waiting_process(&self) -> Result<(), Failure> {
        match self.process()?.map(|id| kill_process(id, Signal::KILL)) {
            None | Some(Ok(()) | Err(Errno::SRCH)) => Ok(()),
            Some(Err(error)) => Err(host_failure("to end a process", &error.into())),
        }
    }

    /// Kills the process of a VM directory if it has no VM. A command was then killed after it had
    /// started the process, and before it created the VM.
    pub(super) fn end_unused_process(&self) -> Result<(), Failure> {
        match self.process()? {
            // After a fork, the ID is that of the command that created the socket. Another process
            // can have the same ID now.
            Some(id) if !self.directory.is_locked_by(id) => Err(Failure {
                code: ErrorCode::ProcessNotAnswering,
                detail: format!(
                    "the process of `{}` has no VM, and does not end",
                    self.directory.name()
                ),
                fix: None,
            }),
            _ => self.end_waiting_process(),
        }
    }

    /// Returns the ID of the process that serves the socket, if there is one. In contrast to an ID
    /// in a file, this one cannot belong to another program.
    ///
    /// Fails if the process has not accepted its previous connections. A blocking connection would
    /// wait for it without a limit.
    pub(crate) fn process(&self) -> Result<Option<Pid>, Failure> {
        let connection = match connect_now(&self.directory.api_socket()) {
            Ok(connection) => UnixStream::from(connection),
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                return Err(Failure {
                    code: ErrorCode::ProcessNotAnswering,
                    detail: format!(
                        "the process of `{}` does not accept connections",
                        self.directory.name()
                    ),
                    fix: None,
                });
            }
            Err(_) => return Ok(None),
        };
        Ok(process_of_peer(&connection))
    }
}

#[cfg(test)]
mod tests {
    use kiln_test_files::TestDirectory;

    use super::*;

    #[test]
    fn a_process_that_waits_has_no_recorded_vm() {
        let files = TestDirectory::new("waiting");
        let directory = RuntimeDirectory::at(files.to_path_buf()).vm("web");
        let claim = directory.clone().claim().unwrap();
        directory.mark_as_waiting().unwrap();
        let failure = BackgroundVm::new(directory).recorded().unwrap_err();
        assert_eq!(failure.code, ErrorCode::VmNotFound);
        assert!(failure.detail.contains("still waiting"), "{failure}");
        drop(claim);
    }
}
