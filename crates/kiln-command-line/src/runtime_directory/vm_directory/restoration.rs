//! VM directories that exist again after a restart of the host.
//!
//! The first command that looks for a VM creates its directory again from the record on the disk.
//! The directory is then like that of a VM whose process was killed, so all commands work with it.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Instant;

use kiln_api::Vm;
use kiln_error_codes::ErrorCode;
use kiln_spec::{UnknownFields, VmSpec};
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::vm_record::{RecordPlace, VmRecord, with_suffix};
use super::{
    Attempt, INTERVAL, Lock, PATIENCE, STORE, VM, VmDirectory, damaged_record, not_usable,
    remove_file_if_present,
};
use crate::failure::Failure;

impl VmDirectory {
    /// Records a background VM, which also exists after a restart of the host. It is visible in
    /// `kiln ps` from now on.
    ///
    /// Returns the path of the record on the disk. The VM can run without it, so a failure to write
    /// it is only a warning.
    pub(crate) fn write_background_vm(&self, vm: &Vm) -> Result<Option<PathBuf>, Failure> {
        self.write_document(vm)?;
        let place = self
            .check_that_it_is_not_elsewhere()
            .and_then(|()| self.new_record_place());
        Ok(self.write_record(place, vm))
    }

    /// Records a background VM that arrives from another host or runtime directory, like
    /// [`Self::write_background_vm`]. The source can have the same name and image store. Its record
    /// then remains until its removal. The record of a third VM that has arrived under this name is
    /// not replaced.
    pub(crate) fn write_arrived_vm(&self, vm: &Vm) -> Result<Option<PathBuf>, Failure> {
        self.write_document(vm)?;
        let place = self.new_record_place();
        let place = if self.check_that_it_is_not_elsewhere().is_ok() {
            place
        } else {
            place.and_then(|place| {
                let arrival = place.of_arrival();
                self.check_that_record_is_not_elsewhere(&arrival)?;
                Ok(arrival)
            })
        };
        Ok(self.write_record(place, vm))
    }

    /// Writes the record on the disk of a VM that its process has recorded, if the process could
    /// not write it. A failure is only a warning, which the user does not see in the log of the
    /// process.
    pub(crate) fn complete_record(&self) {
        if matches!(self.place_of_own_record(), Ok(Some(_))) {
            return;
        }
        match self.read_vm() {
            Ok(vm) => {
                let place = self
                    .check_that_it_is_not_elsewhere()
                    .and_then(|()| self.new_record_place());
                self.write_record(place, &vm);
            }
            Err(failure) => log::warn!("{}", failure.detail),
        }
    }

    /// Removes the record on the disk of a VM whose creation has failed after its process had
    /// recorded it. A failure is only a warning, because the user must learn why the VM does not
    /// exist. The caller holds the lock.
    pub(crate) fn remove_new_record(&self) {
        // A name without a VM can have the record of a VM in another runtime directory.
        if self.has_vm()
            && let Err(failure) = self.remove_record()
        {
            log::warn!("{}", failure.detail);
        }
    }

    /// Writes the record on the disk to a new place, and returns its path. A failure is only a
    /// warning.
    fn write_record(&self, place: Result<RecordPlace, Failure>, vm: &Vm) -> Option<PathBuf> {
        let written = place.and_then(|place| {
            place.write(vm, self.runtime_directory())?;
            Ok(place.path())
        });
        written
            .inspect_err(|failure| {
                log::warn!(
                    "the disk has no current record of the VM `{}`, which is necessary after a \
                     restart of the host: {}",
                    self.name,
                    failure.detail
                );
            })
            .ok()
    }

    /// Returns the place for the record of a new VM, whose directory names its image store
    /// afterwards.
    fn new_record_place(&self) -> Result<RecordPlace, Failure> {
        let store = self.store()?.ok_or_else(|| Failure {
            code: ErrorCode::ImageStoreNotUsable,
            detail: "the user has no home directory".to_owned(),
            fix: None,
        })?;
        // `kiln start` has created the VM again in a directory of Kiln 1.0.
        if !self.path.join(STORE).exists() {
            self.write_store(&store)?;
        }
        Ok(RecordPlace::new(&store.vm_directory(), &self.name))
    }

    /// Returns the place of the record with this name, whether or not it exists. Returns `None` if
    /// the user has no image store.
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
    pub(super) fn place_of_own_record(&self) -> Result<Option<RecordPlace>, Failure> {
        let place = self.expected_place()?;
        let has_record = |place: &RecordPlace| match place.read() {
            Ok(record) => record.is_some_and(|record| self.owns(&record)),
            Err(_) => true,
        };
        Ok(place.filter(has_record))
    }

    /// Returns the paths of a file, such as `vm.json.fork`, about an unfinished change of this VM.
    /// The first one is that of a new file. It is next to the record on the disk if there is one,
    /// so that it also exists after a restart of the host.
    pub(super) fn paths_beside_record(&self, file: &str) -> [PathBuf; 2] {
        let here = self.path.join(file);
        let suffix = file.strip_prefix(VM).unwrap_or(file);
        let record = self.place_of_own_record().ok().flatten();
        let record = record.map(|place| with_suffix(&place.path(), suffix));
        [record.unwrap_or_else(|| here.clone()), here]
    }

    /// Writes a document about an unfinished change to a file with this name.
    pub(super) fn write_beside_record(
        &self,
        file: &str,
        document: &impl Serialize,
    ) -> Result<(), Failure> {
        let [path, _] = self.paths_beside_record(file);
        // The rename is atomic, so that a kill leaves no incomplete file.
        let unfinished = with_suffix(&path, ".new");
        let write = || {
            fs::write(&unfinished, serde_json::to_vec_pretty(document)?)?;
            fs::rename(&unfinished, &path)
        };
        write().map_err(|error| {
            // No other command removes this file from the runtime directory.
            let _ = fs::remove_file(&unfinished);
            not_usable(&path, &error)
        })
    }

    /// Reads the document about an unfinished change, if there is one.
    pub(super) fn read_beside_record<Document: DeserializeOwned>(
        &self,
        file: &str,
    ) -> Result<Option<Document>, Failure> {
        for path in self.paths_beside_record(file) {
            match fs::read(&path) {
                Ok(text) => {
                    let document = kiln_spec::read_json(&text, UnknownFields::Ignore);
                    return document
                        .map(Some)
                        .map_err(|error| damaged_record(&path, &self.name, &error));
                }
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(not_usable(&path, &error)),
            }
        }
        Ok(None)
    }

    /// Removes the file about an unfinished change.
    pub(super) fn remove_beside_record(&self, file: &str) -> Result<(), Failure> {
        let mut paths = self.paths_beside_record(file).into_iter();
        paths.try_for_each(|path| remove_file_if_present(&path))
    }

    /// Returns the place of the arrival if it is that of this VM, and that of the record otherwise.
    fn expected_place(&self) -> Result<Option<RecordPlace>, Failure> {
        let place = self.record_place()?;
        Ok(place.map(|place| {
            let arrival = place.of_arrival();
            let record = arrival.read().ok().flatten();
            if record.is_some_and(|record| self.owns(&record)) {
                arrival
            } else {
                place
            }
        }))
    }

    /// Removes the record of this VM on the disk, even if it is damaged. The caller holds the lock.
    pub(crate) fn remove_record(&self) -> Result<(), Failure> {
        let place = self.expected_place()?;
        let place = place.filter(|place| match place.read() {
            Ok(Some(record)) => self.owns(&record),
            Ok(None) | Err(_) => true,
        });
        place.map_or(Ok(()), |place| place.remove())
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
        place.map_or(Ok(()), |place| {
            self.check_that_record_is_not_elsewhere(&place)
        })
    }

    /// Implements [`Self::check_that_it_is_not_elsewhere`] for one record.
    fn check_that_record_is_not_elsewhere(&self, place: &RecordPlace) -> Result<(), Failure> {
        let record = place.read().ok().flatten();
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

    /// Creates the directory again if only the record of the VM still exists, or can still be read.
    pub(crate) fn restore(&self) -> Result<(), Failure> {
        self.remove_damaged_document()?;
        self.complete_unfinished_child()?;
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
            return self.remove(&lock);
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

    /// Removes the document of a VM without a process if it is damaged, and the record can replace
    /// it. On macOS, the directory is on the disk, so a power failure can damage it.
    fn remove_damaged_document(&self) -> Result<(), Failure> {
        if !self.has_damaged_document() || !matches!(self.own_record(), Ok(Some(_))) {
            return Ok(());
        }
        // A running process has the lock, and so does another command that restores the VM.
        let Attempt::Acquired(_lock) = self.try_lock()? else {
            return Ok(());
        };
        if self.has_damaged_document() {
            remove_file_if_present(&self.path.join(VM))?;
        }
        Ok(())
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
        let Some(place) = self.expected_place()? else {
            return Ok(None);
        };
        Ok(place.read()?.filter(|record| self.owns(record)))
    }

    /// Returns the specs in the records with this name that are those of VMs on other hosts or in
    /// other runtime directories. A damaged record has no known spec.
    pub(crate) fn specs_elsewhere(&self) -> impl Iterator<Item = VmSpec> {
        let place = self.record_place().ok().flatten();
        let places = place
            .into_iter()
            .flat_map(|place| [place.of_arrival(), place]);
        let records = places.filter_map(|place| place.read().ok()?);
        let elsewhere = records.filter(|record| !self.owns(record));
        elsewhere.map(|record| record.into_vm(&self.name).spec)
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
