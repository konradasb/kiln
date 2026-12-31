//! A snapshot from which a VM can be restored.

use std::env::consts::ARCH;
use std::fs::File;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

use kiln_paging::ServerSocket;
use kiln_snapshot::{
    Description, PAGE_SIZE, STATE_FILE, SnapshotStream, WORKING_SET_FILE, WorkingSet,
    read_state_text,
};
use kiln_spec::{
    DiskSpec, LayerServerSpec, MemoryOrigin, SavedClock, SavedMemory, SpecError, SpecOverrides,
    VmSpec,
};

use super::RestoreError;
use super::chain::{Chain, DiskLayers};
use super::saved_directory::{SavedDirectory, cannot_open, is_directory};
use super::served_disks;
use super::stream_files::StreamInput;
use crate::machine::{MemoryLayout, check_spec};
use crate::{MachineError, MachineState, PassedFiles, Provisions, RestoredMemory, Vm};

/// A VM in a snapshot.
#[derive(Debug)]
pub struct SavedVm {
    /// The description of the snapshot.
    pub(super) description: Description,
    /// The machine state.
    pub(super) state: MachineState,
    /// The snapshot directory, or the path of the stream.
    directory: SavedDirectory,
    /// The rest of the stream, for a snapshot in a stream.
    stream: Option<SnapshotStream<StreamInput>>,
    /// The directories of the possible ancestors.
    parents: Vec<PathBuf>,
    /// The disk server that provides the files of the disks, if they are not in the directories.
    pub(super) disk_server: Option<LayerServerSpec>,
}

impl SavedVm {
    /// Reads a snapshot, except for the memory. If the path is not a directory, it is that of a
    /// stream. The snapshot is untrusted.
    ///
    /// # Errors
    ///
    /// Fails if the state is missing, damaged, or unsuitable for this version or host.
    pub fn open(path: &Path) -> Result<Self, RestoreError> {
        Self::open_passed(path, &PassedFiles::default())
    }

    /// Like [`Self::open`], but `path` can also refer to a directory or a stream in `passed`, and
    /// files in `passed` can replace those of the directory. A path at which any file is replaced
    /// is always that of a directory.
    ///
    /// # Errors
    ///
    /// Fails like [`Self::open`], and if a file descriptor was not passed.
    pub fn open_passed(path: &Path, passed: &PassedFiles) -> Result<Self, RestoreError> {
        Self::open_unless_cancelled(path, passed, None)
    }

    /// Like [`Self::open_passed`], but once the file `cancellation` is readable, this method and
    /// [`Self::restore`] no longer wait for a stream or its data, and fail.
    ///
    /// # Errors
    ///
    /// Fails like [`Self::open_passed`], and after a cancellation.
    pub fn open_unless_cancelled(
        path: &Path,
        passed: &PassedFiles,
        cancellation: Option<OwnedFd>,
    ) -> Result<Self, RestoreError> {
        let duplicate = passed.duplicate(path).map_err(cannot_open(path))?;
        let has_directory = passed.replaced_in(path).next().is_some()
            || match &duplicate {
                Some(file) => is_directory(file).map_err(cannot_open(path))?,
                None => path.is_dir(),
            };
        let (directory, stream) = if has_directory {
            (SavedDirectory::find(path, passed)?, None)
        } else {
            let file = match duplicate {
                Some(file) => File::from(file),
                None => StreamInput::open_file(path).map_err(cannot_open(path))?,
            };
            (SavedDirectory::at(path), Some(file))
        };
        let stream = stream.map(|file| SnapshotStream::open(StreamInput { file, cancellation }));
        let stream = stream.transpose()?;
        let (description, state) = if let Some(stream) = &stream {
            read_machine(stream.state(), path)?
        } else {
            read_machine(directory.read(STATE_FILE)?, &directory.path_of(STATE_FILE))?
        };
        Ok(Self {
            description,
            state,
            directory,
            stream,
            parents: Vec::new(),
            disk_server: None,
        })
    }

    /// Returns the machine state in the snapshot stream `input`. Reads only the beginning of the
    /// stream, with the checks of [`Self::open`].
    ///
    /// # Errors
    ///
    /// Fails like [`Self::open`].
    pub fn state_in_stream(input: impl Read) -> Result<MachineState, RestoreError> {
        let stream = SnapshotStream::open(input)?;
        let (_, state) = read_machine(stream.state(), Path::new(STATE_FILE))?;
        Ok(state)
    }

    /// Sets the directories of the ancestors of an incremental snapshot, up to a full one. They can
    /// be in any order. Other snapshots are ignored. The paths can refer to directories among the
    /// passed files of the restore, which can also replace files of the directories.
    #[must_use]
    pub fn with_parents(self, parents: Vec<PathBuf>) -> Self {
        Self { parents, ..self }
    }

    /// Reads the files of the disks from a disk server on demand, and not from the directories of
    /// the snapshot and its ancestors. The file of the disk `root` in the snapshot `ID` is the
    /// image `ID/disk-root`. The images become layers in the spec of the VM. The server also
    /// replaces the previous one of the disks in the snapshot, for layers that the spec already
    /// contains.
    #[must_use]
    pub fn with_disk_server(self, disk_server: Option<LayerServerSpec>) -> Self {
        Self {
            disk_server,
            ..self
        }
    }

    /// Returns the description of the snapshot.
    #[must_use]
    pub fn description(&self) -> &Description {
        &self.description
    }

    /// Returns the machine state.
    #[must_use]
    pub fn state(&self) -> &MachineState {
        &self.state
    }

    /// Returns the spec of the future VM.
    #[must_use]
    pub fn spec(&self) -> &VmSpec {
        &self.state.spec
    }

    /// Changes the host resources of the future VM.
    ///
    /// # Errors
    ///
    /// Fails if an override refers to a device that the VM does not have.
    pub fn override_spec(&mut self, overrides: &SpecOverrides) -> Result<(), SpecError> {
        overrides.apply_to(&mut self.state.spec)
    }

    /// Creates the paused VM, whose memory is loaded as `memory` specifies. With a lazy load, or
    /// with disks in the snapshot, the snapshot and its ancestors must not change during the life
    /// of the VM. The memory in a stream is always read immediately. `clock` specifies the time of
    /// the guest after the restore. If the snapshot was opened with passed files, `provisions` must
    /// contain the same files. They can include the directories of the ancestors and a connection
    /// to the memory server, and are closed on return.
    ///
    /// # Errors
    ///
    /// Fails if the memory or a disk is unavailable, or if this host cannot restore the machine.
    pub fn restore(
        mut self,
        memory: &SavedMemory,
        clock: SavedClock,
        provisions: impl Into<Provisions>,
    ) -> Result<Vm, RestoreError> {
        check_spec(&self.state.spec)?;
        if let Some(stream) = self.stream.take() {
            return self.restore_from_stream(stream, memory, clock, provisions.into());
        }
        let provisions = provisions.into();
        let passed = &provisions.files;
        let origin = memory.origin().map_err(MachineError::from)?;
        let parents = self.parents.iter();
        let parents = parents.map(|path| SavedDirectory::find(path, passed));
        let parents = parents.collect::<Result<Vec<_>, _>>()?;
        let chain = Chain::read(&self.directory, &self.description, &parents)?;
        let disks = self.disks(&chain)?;
        let disks = match &self.disk_server {
            Some(server) => served_disks::list_in(&mut self.state.spec, server, disks),
            None => disks
                .into_iter()
                .map(|(id, layers)| (id, layers.files))
                .collect(),
        };
        let layout = MemoryLayout::of_state(&self.state)?;
        let snapshot = self.description.id;
        let working_set = self.working_set();
        let memory = match origin {
            MemoryOrigin::Files => {
                if self.description.memory_bytes != layout.size().as_u64() {
                    return Err(self.contradiction());
                }
                let files = chain.open_memory()?;
                RestoredMemory::from_files(&layout, snapshot, files, working_set, memory.load)?
            }
            // The server merges the memory of incremental snapshots itself.
            MemoryOrigin::Server { socket, timeout } => RestoredMemory::from_server(
                &layout,
                snapshot,
                server_socket(socket, passed)?,
                timeout,
                working_set,
                memory.load,
            )?,
        };
        Ok(Vm::restore(self.state, memory, disks, clock, provisions)?)
    }

    /// Returns the recorded working set, if the snapshot contains one.
    fn working_set(&self) -> Option<WorkingSet> {
        let file = self.directory.read(WORKING_SET_FILE).ok()?;
        let page_count = self.description.memory_bytes / PAGE_SIZE;
        WorkingSet::read(file, self.description.id, page_count)
            .inspect_err(|error| {
                let path = self.directory.path_of(WORKING_SET_FILE);
                log::warn!("{} was ignored: {error}", path.display());
            })
            .ok()
    }

    /// Returns the files of the disks in the snapshot, by the ID of the disk.
    fn disks(&self, chain: &Chain<'_>) -> Result<Vec<(String, DiskLayers)>, RestoreError> {
        let disks = self.description.disks.iter().map(|saved| {
            let mut known = self.state.spec.disks.iter();
            let disk = known.find(|disk| disk.id.as_ref() == Some(&saved.id));
            if !disk.is_some_and(DiskSpec::has_overlay) {
                return Err(self.contradiction());
            }
            Ok((saved.id.clone(), chain.disk_layers(&saved.id)?))
        });
        disks.collect()
    }

    /// Returns the error for a state that does not match the description.
    pub(super) fn contradiction(&self) -> RestoreError {
        RestoreError::Unsuitable {
            path: self.directory.path_of(STATE_FILE),
            problem: "the description does not match the machine state",
        }
    }
}

/// Returns the socket of a memory server, which can be a passed connection.
fn server_socket<'path>(
    path: &'path Path,
    passed: &PassedFiles,
) -> Result<ServerSocket<'path>, RestoreError> {
    let connection = passed.duplicate(path).map_err(cannot_open(path))?;
    Ok(connection.map_or(ServerSocket::Path(path), ServerSocket::Connection))
}

/// Reads a machine state for this host. `path` is for error messages.
pub(crate) fn read_machine(
    file: impl Read,
    path: &Path,
) -> Result<(Description, MachineState), RestoreError> {
    let invalid = |source| RestoreError::State {
        path: path.to_owned(),
        source,
    };
    let (description, state) = read_state_text(file).map_err(invalid)?;
    // The state of another architecture has other fields, so its parsing would fail first.
    if description.architecture != ARCH {
        let architecture = description.architecture;
        return Err(RestoreError::OtherArchitecture { architecture });
    }
    Ok((description, state.parse().map_err(invalid)?))
}

#[cfg(test)]
mod tests {
    use kiln_snapshot::{SnapshotId, write_state};
    use serde_json::json;

    use super::*;

    /// Returns the error for a snapshot of a VM of this architecture with an invalid state.
    fn refusal(architecture: &str) -> RestoreError {
        let description = Description {
            id: SnapshotId::from_random([1; 16]),
            parent: None,
            kiln: "1.0.0".to_owned(),
            architecture: architecture.to_owned(),
            created: "2026-12-22T09:00:00.000Z".to_owned(),
            memory_bytes: 1 << 20,
            page_bytes: PAGE_SIZE,
            changed_pages_crc32: None,
            disks: Vec::new(),
        };
        let mut file = Vec::new();
        write_state(&mut file, &description, &json!({ "registers": 7 })).unwrap();
        read_machine(&file[..], Path::new(STATE_FILE)).unwrap_err()
    }

    #[test]
    fn the_architecture_is_checked_before_the_state() {
        let refused = refusal("riscv64");
        let RestoreError::OtherArchitecture { architecture } = refused else {
            panic!("{refused}");
        };
        assert_eq!(architecture, "riscv64");
        assert!(matches!(refusal(ARCH), RestoreError::State { .. }));
    }
}
