//! A background VM that a command has just created.
//!
//! The user can only find the VM by its name, which the command prints at the end. A signal such as
//! Ctrl-C must therefore not end the command between the creation and this output.

use std::io::{self, Write};

use kiln_sdk::Error as ClientError;

use super::BackgroundVm;
use crate::deferred_signals::DeferredSignals;
use crate::failure::Failure;
use crate::removable::Removable;
use crate::vm_client::VmClient;

/// A new VM. Until drop, a signal does not end this process.
#[derive(Debug)]
pub(crate) struct CreatedVm {
    /// The VM.
    pub(super) vm: BackgroundVm,
    /// The signals.
    pub(super) signals: DeferredSignals,
}

impl CreatedVm {
    /// Continues to defer the signals until the end of `signals`, which were blocked before those
    /// of this VM.
    pub(crate) fn with_signals(self, signals: DeferredSignals) -> Self {
        Self { signals, ..self }
    }

    /// Returns the VM. A signal that has arrived ends this process, unless the caller blocks it.
    pub(crate) fn into_vm(self) -> BackgroundVm {
        self.vm
    }

    /// Starts the VM. Removes it after a failure or a signal.
    pub(crate) fn start(&self) -> Result<(), Failure> {
        self.run(VmClient::start)
    }

    /// Resumes the VM, which was restored. Removes it after a failure or a signal.
    pub(crate) fn resume(&self) -> Result<(), Failure> {
        self.run(VmClient::resume)
    }

    /// Runs the guest with a request. Removes the VM if the guest cannot run.
    fn run(&self, request: impl Fn(&VmClient) -> Result<(), Failure>) -> Result<(), Failure> {
        let signals = self.signals.file();
        let result = signals.and_then(|signals| request(&self.vm.client.cancelled_by(signals)));
        let Err(failure) = result else {
            return Ok(());
        };
        // The VM can have stopped by itself, for example because its memory server has failed.
        let stop = self.vm.vm().ok().and_then(|vm| vm.stop);
        let cause = stop.and_then(|stop| stop.problem);
        if let Err(failure) = self.vm.remove(Removable::Any) {
            log::warn!("cannot remove the VM: {}", failure.detail);
        }
        Err(cause.map_or(failure, |problem| {
            ClientError::Problem(Box::new(problem)).into()
        }))
    }

    /// Prints the name of the VM.
    pub(crate) fn print_name(&self, output: &mut dyn Write) -> io::Result<()> {
        writeln!(output, "{}", self.vm.directory().name())
    }
}
