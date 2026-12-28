//! The restore of a VM from a snapshot stream, without a snapshot directory.
//!
//! The memory is read directly into the memory of the new guest. Disks must be files, so the disks
//! in the stream become unnamed temporary files, which exist as long as the VM.

use std::collections::BTreeMap;
use std::collections::hash_map::RandomState;
use std::fs::{self, File, OpenOptions};
use std::hash::BuildHasher;
use std::io;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process;

use kiln_memory::GuestMemory;
use kiln_snapshot::{MEMORY_FILE, SavedDisk, SnapshotSink, SnapshotStream};
use kiln_spec::{MemoryOrigin, SavedClock, SavedMemory};

use super::stream_files::StreamInput;
use super::{RestoreError, SavedVm};
use crate::machine::{MemoryLayout, RestoredDisks};
use crate::{MachineError, PassedFiles, Provisions, RestoredMemory, Vm};

impl SavedVm {
    /// Creates the VM from the rest of the stream. Reads all memory before it returns.
    pub(super) fn restore_from_stream(
        self,
        stream: SnapshotStream<StreamInput>,
        memory: &SavedMemory,
        clock: SavedClock,
        provisions: Provisions,
    ) -> Result<Vm, RestoreError> {
        let unsuitable = |problem| RestoreError::StreamNotRestorable { problem };
        if self.description.parent.is_some() {
            return Err(unsuitable("it is an incremental snapshot"));
        }
        if memory.origin().map_err(MachineError::from)? != MemoryOrigin::Files {
            return Err(unsuitable(
                "a stream cannot be combined with a memory server",
            ));
        }
        if self.disk_server.is_some() {
            return Err(unsuitable("a stream cannot be combined with a disk server"));
        }
        let layout = MemoryLayout::of_state(&self.state)?;
        if self.description.memory_bytes != layout.size().as_u64() {
            return Err(self.contradiction());
        }
        let disks = self.disk_files(&provisions.files)?;
        let memory = layout.allocate()?;
        memory.open_page_table();
        let mut sink = GuestSink {
            memory,
            disks,
            current_disk: None,
        };
        stream.read_files(&mut sink)?;
        layout.prefault(&sink.memory)?;
        let mut restored = RestoredDisks::default();
        for saved in &self.description.disks {
            let file = sink.disks.get(&SavedDisk::file_name(&saved.id));
            let path = file.map(|file| file.path.clone());
            restored.insert(saved.id.clone(), path.into_iter().collect());
        }
        let memory = RestoredMemory::from_stream(sink.memory, self.description.id);
        // The temporary files are unlinked on return. The VM has them open.
        Ok(Vm::restore(
            self.state, memory, restored, clock, provisions,
        )?)
    }

    /// Creates a file for each disk in the snapshot, in the directory of its temporary overlay.
    fn disk_files(
        &self,
        passed: &PassedFiles,
    ) -> Result<BTreeMap<String, TemporaryFile>, RestoreError> {
        let mut files = BTreeMap::new();
        for saved in &self.description.disks {
            let mut disks = self.state.spec.disks.iter();
            let disk = disks.find(|disk| disk.id.as_ref() == Some(&saved.id));
            let disk = disk.ok_or_else(|| self.contradiction())?;
            // A persistent overlay needs its layers after the stop of the VM.
            let directory = disk.temporary_overlay.as_ref();
            let directory = directory.ok_or(RestoreError::StreamNotRestorable {
                problem: "it contains a disk without a temporary overlay",
            })?;
            let file = passed
                .directory(directory)
                .and_then(|directory| TemporaryFile::create(&directory));
            let name = SavedDisk::file_name(&saved.id);
            let file = file.map_err(|source| not_stored(&name, source))?;
            files.insert(name, file);
        }
        Ok(files)
    }
}

/// Stores the files of a stream in the memory of a guest and in the files of its disks.
struct GuestSink {
    /// The memory.
    memory: GuestMemory,
    /// The disks, by their file names in the snapshot.
    disks: BTreeMap<String, TemporaryFile>,
    /// The name of the current file, or `None` for the memory.
    current_disk: Option<String>,
}

impl GuestSink {
    /// Changes the file of a disk.
    fn change_disk(
        &self,
        name: &str,
        change: impl FnOnce(&File) -> io::Result<()>,
    ) -> Result<(), RestoreError> {
        let disk = self.disks.get(name).ok_or(io::ErrorKind::NotFound.into());
        let changed = disk.and_then(|disk| change(&disk.file));
        changed.map_err(|source| not_stored(name, source))
    }
}

impl SnapshotSink for GuestSink {
    type Error = RestoreError;

    fn begin_file(&mut self, name: &str, bytes: u64) -> Result<(), RestoreError> {
        self.current_disk = (name != MEMORY_FILE).then(|| name.to_owned());
        match &self.current_disk {
            Some(name) => self.change_disk(name, |file| file.set_len(bytes)),
            None => Ok(()),
        }
    }

    fn write_data(&mut self, position: u64, data: &[u8]) -> Result<(), RestoreError> {
        match &self.current_disk {
            Some(name) => self.change_disk(name, |file| file.write_all_at(data, position)),
            None => Ok(self.memory.write_to_part_of_whole_file(position, data)?),
        }
    }
}

/// A temporary file, which is unlinked on drop, and exists as long as it is open.
pub(crate) struct TemporaryFile {
    /// The path of the file.
    pub(crate) path: PathBuf,
    /// The file, open for writing.
    pub(crate) file: File,
}

impl TemporaryFile {
    /// Creates a file that only this user can read.
    pub(crate) fn create(directory: &Path) -> io::Result<Self> {
        // The hash keys are random, so the name is unique.
        let number = RandomState::new().hash_one(process::id());
        let path = directory.join(format!(".kiln-layer-{number:016x}"));
        let mut options = OpenOptions::new();
        let file = options
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        Ok(Self { path, file })
    }
}

impl Drop for TemporaryFile {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_file(&self.path) {
            log::warn!("cannot remove {}: {error}", self.path.display());
        }
    }
}

/// Returns the error for a disk whose contents cannot be stored.
fn not_stored(disk: &str, source: io::Error) -> RestoreError {
    RestoreError::DiskNotStored {
        disk: disk.to_owned(),
        source,
    }
}
