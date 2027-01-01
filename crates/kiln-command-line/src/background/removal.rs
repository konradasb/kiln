//! The removal of background VMs.

use kiln_api::VmState;
use kiln_error_codes::ErrorCode;

use super::BackgroundVm;
use super::data_users::{remove_unless_needed, runtime_directory_of};
use crate::failure::Failure;
use crate::image_vm::VmFiles;
use crate::removable::Removable;

impl BackgroundVm {
    /// Kills the VM and removes its directory, if it is one of these VMs. Succeeds if another
    /// command has already removed it.
    ///
    /// A signal such as Ctrl-C ends this process only afterwards. Otherwise, the directory could
    /// remain without a process, like that of a failed VM.
    pub(crate) fn remove(&self, removable: Removable) -> Result<(), Failure> {
        let Some(_change) = self.begin_change_if_present()? else {
            return Ok(());
        };
        if removable != Removable::Any && !self.is_waiting() {
            removable.check(self.client.label(), self.state_before_removal()?)?;
        }
        let files = match (self.directory.store()?, self.directory.read_vm()) {
            (Some(store), Ok(vm)) => VmFiles::needed_by(&vm.spec, &store),
            _ => Vec::new(),
        };
        self.end_process()?;
        // The last VM that needs the files removes them.
        let remove_files = |reserved| {
            let mut files = files.iter();
            files.try_for_each(|files| {
                remove_unless_needed(files, &runtime_directory_of(files), reserved)
            })
        };
        let Some(lock) = self.directory.lock_after_end()? else {
            // The process of a terminal VM has removed the directory.
            return remove_files(None);
        };
        self.directory.remove_record()?;
        self.directory.unlist(&lock)?;
        let removed = remove_files(Some(&self.directory));
        // This releases the name. In another order, the files could already be those of a new VM.
        self.directory.remove(&lock)?;
        removed
    }

    /// Returns the state of the VM, also if Kiln cannot read its document. Without a process, such a
    /// VM has stopped, and can only be removed.
    fn state_before_removal(&self) -> Result<VmState, Failure> {
        match self.vm() {
            Err(_) if self.directory.has_damaged_document() && self.process()?.is_none() => {
                Ok(VmState::Stopped)
            }
            vm => Ok(vm?.state),
        }
    }

    /// Ends the process, whether or not it has received its VM.
    pub(super) fn end_process(&self) -> Result<(), Failure> {
        if self.is_waiting() {
            return self.end_waiting_process();
        }
        match self.client.delete() {
            Err(failure) if failure.code == ErrorCode::VmNotFound => self.end_unused_process(),
            deleted => deleted,
        }
    }
}
