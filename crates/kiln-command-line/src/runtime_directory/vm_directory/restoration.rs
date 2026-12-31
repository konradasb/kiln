//! VM directories that exist again after a restart of the host.
//!
//! The first command that looks for a VM creates its directory again from the record on the disk.
//! The directory is then like that of a VM whose process was killed, so all commands work with it.

use std::path::{Path, PathBuf};
use std::thread;
use std::time::Instant;

use kiln_api::Vm;
use kiln_error_codes::ErrorCode;
use kiln_spec::VmSpec;

use super::vm_record::{RecordPlace, VmRecord};
use super::{INTERVAL, Lock, PATIENCE, STORE, VmDirectory, not_usable};
use crate::failure::Failure;

impl VmDirectory {
    /// Records a background VM, which also exists after a restart of the host. It is visible in
    /// `kiln ps` from now on.
    ///
    /// Returns the path of the record on the disk. The VM can run without it, so a failure to write
    /// it is only a warning.
    pub(crate) fn write_background_vm(&self, vm: &Vm) -> Result<Option<PathBuf>, Failure> {
        self.write_document(vm)?;
        match self.write_record(vm) {
            Ok(path) => Ok(Some(path)),
            Err(failure) => {
                log::warn!(
                    "the disk has no current record of the VM `{}`, which is necessary after a \
                     restart of the host: {}",
                    self.name,
                    failure.detail
                );
                Ok(None)
            }
        }
    }

    /// Writes the record on the disk, and returns its path.
    fn write_record(&self, vm: &Vm) -> Result<PathBuf, Failure> {
        let store = self.store()?.ok_or_else(|| Failure {
            code: ErrorCode::ImageStoreNotUsable,
            detail: "the user has no home directory".to_owned(),
            fix: None,
        })?;
        self.check_that_it_is_not_elsewhere()?;
        // `kiln start` has created the VM again in a directory of Kiln 1.0.
        if !self.path.join(STORE).exists() {
            self.write_store(&store)?;
        }
        let place = RecordPlace::new(&store.vm_directory(), &self.name);
        place.write(vm, self.runtime_directory())?;
        Ok(place.path())
    }

    /// Returns the place of the record, whether or not it exists. Returns `None` if the user has no
    /// image store.
    fn record_place(&self) -> Result<Option<RecordPlace>, Failure> {
        let store = self.store()?;
        Ok(store.map(|store| RecordPlace::new(&store.vm_directory(), &self.name)))
    }

    /// Updates the record on the disk, if this VM has one.
    pub(super) fn update_record(&self, vm: &Vm) -> Result<(), Failure> {
        match self.place_of_own_record()? {
            Some(place) => place.write(vm, self.runtime_directory()),
            None => Ok(()),
        }
    }

    /// Checks that [`Self::update_record`] will succeed.
    pub(super) fn check_record_writable(&self, vm: &Vm) -> Result<(), Failure> {
        match self.place_of_own_record()? {
            Some(place) => place.check_writable(vm, self.runtime_directory()),
            None => Ok(()),
        }
    }

    /// Returns the place of the record on the disk, if this VM has one. It can be damaged.
    fn place_of_own_record(&self) -> Result<Option<RecordPlace>, Failure> {
        let place = self.record_place()?;
        Ok(place.filter(|_| !matches!(self.own_record(), Ok(None))))
    }

    /// Removes the record of this VM on the disk, even if it is damaged. The caller holds the lock.
    pub(crate) fn remove_record(&self) -> Result<(), Failure> {
        match self.record_place()? {
            Some(place) if self.check_that_it_is_not_elsewhere().is_ok() => place.remove(),
            _ => Ok(()),
        }
    }

    /// Returns whether Kiln cannot read the record of a VM with this name.
    pub(crate) fn has_damaged_record(&self) -> bool {
        let place = self.record_place().ok().flatten();
        place.is_some_and(|place| place.read().is_err())
    }

    /// Checks that the record with this name is not that of a VM on another host or in another
    /// runtime directory. A damaged record could be that of any VM, and is accepted.
    pub(crate) fn check_that_it_is_not_elsewhere(&self) -> Result<(), Failure> {
        let place = self.record_place()?;
        let record = place.and_then(|place| place.read().ok().flatten());
        let Some(record) = record.filter(|record| !self.owns(record)) else {
            return Ok(());
        };
        if !record.is_of_this_host() {
            return Err(Failure {
                code: ErrorCode::NameTaken,
                detail: format!(
                    "a VM `{}` belongs to another host with the same image store",
                    self.name
                ),
                fix: Some(
                    "use another name, or select another store with `KILN_IMAGES`".to_owned(),
                ),
            });
        }
        let directory = record.runtime_directory;
        let variable = directory.parent().unwrap_or(&directory).display();
        Err(Failure {
            code: ErrorCode::NameTaken,
            detail: format!(
                "a VM `{}` belongs to another runtime directory, {}",
                self.name,
                directory.display()
            ),
            fix: Some(format!("select it with `XDG_RUNTIME_DIR={variable}`")),
        })
    }

    /// Creates the directory again if only the record of the VM still exists.
    pub(crate) fn restore(&self) -> Result<(), Failure> {
        if self.is_existing_or_expected() {
            return Ok(());
        }
        let Some(record) = self.own_record()? else {
            return Ok(());
        };
        self.check_that_process_has_ended(&record)?;
        let Some(lock) = self.lock_for_restoration()? else {
            return Ok(());
        };
        // Another command may have removed the VM in the meantime.
        let Some(record) = self.own_record()? else {
            return self.remove(lock);
        };
        self.remove_temporary_files()?;
        if let Some(store) = &self.selected_store {
            self.write_store(store)?;
        }
        // Every background VM has log files. The previous ones were in memory.
        for log in [self.console_log(), self.kiln_log()] {
            Self::open_log(&log)?;
        }
        self.write_document(&record.into_vm(&self.name))
    }

    /// Returns the lock of the new directory, or `None` if another command creates it.
    fn lock_for_restoration(&self) -> Result<Option<Lock>, Failure> {
        let started = Instant::now();
        loop {
            let lock = self.make_and_lock();
            let lock = lock.map_err(|error| not_usable(&self.path, &error))?;
            if self.is_existing_or_expected() {
                return Ok(None);
            }
            if lock.is_some() {
                return Ok(lock);
            }
            if started.elapsed() >= PATIENCE {
                return Err(self.not_ended_in_time());
            }
            thread::sleep(INTERVAL);
        }
    }

    /// Returns the record if it is that of this VM.
    fn own_record(&self) -> Result<Option<VmRecord>, Failure> {
        let Some(place) = self.record_place()? else {
            return Ok(None);
        };
        Ok(place.read()?.filter(|record| self.owns(record)))
    }

    /// Returns the spec in the record with this name, if it is that of a VM on another host or in
    /// another runtime directory. A damaged record has no known spec.
    pub(crate) fn spec_elsewhere(&self) -> Option<VmSpec> {
        let record = self.record_place().ok()??.read().ok()??;
        (!self.owns(&record)).then(|| record.into_vm(&self.name).spec)
    }

    /// Returns whether a record with this name is that of this VM.
    fn owns(&self, record: &VmRecord) -> bool {
        record.is_of_this_host() && record.runtime_directory == self.runtime_directory()
    }

    /// Checks that the process of a VM without a directory has ended. The directory can also
    /// disappear while the host runs: `systemd` removes it when the user has logged out.
    fn check_that_process_has_ended(&self, record: &VmRecord) -> Result<(), Failure> {
        let process = record.process.as_ref();
        let Some(process) = process.filter(|process| process.is_running()) else {
            return Ok(());
        };
        let id = process.id;
        Err(Failure {
            code: ErrorCode::RuntimeDirectoryNotUsable,
            detail: format!(
                "the VM `{}` still runs in process {id}, but its directory {} was removed",
                self.name,
                self.path.display()
            ),
            fix: Some(format!(
                "shut the guest down with `kill {id}`, and then start the VM again"
            )),
        })
    }

    /// Returns the runtime directory that contains this directory.
    fn runtime_directory(&self) -> &Path {
        self.path.parent().unwrap_or(&self.path)
    }
}
