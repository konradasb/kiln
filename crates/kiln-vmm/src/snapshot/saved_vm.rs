//! A snapshot from which a VM can be restored.

use std::env::consts::ARCH;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use kiln_paging::ServerSocket;
use kiln_snapshot::{
    Description, PAGE_SIZE, STATE_FILE, SnapshotStream, WORKING_SET_FILE, WorkingSet, read_state,
};
use kiln_spec::{MemoryOrigin, SavedClock, SavedMemory, SpecError, SpecOverrides, VmSpec};

use super::RestoreError;
use super::chain::Chain;
use super::saved_directory::{ReopenableFile, SavedDirectory, cannot_open, is_directory};
use super::stream_files::StreamInput;
use crate::machine::{MemoryLayout, RestoredDisks};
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

    /// Like [`Self::open`], but `path` can also refer to a directory or a stream in `passed`.
    ///
    /// # Errors
    ///
    /// Fails like [`Self::open`], and if the file descriptor was not passed.
    pub fn open_passed(path: &Path, passed: &PassedFiles) -> Result<Self, RestoreError> {
        let duplicate = passed.duplicate(path).map_err(cannot_open(path))?;
        let (directory, stream) = match duplicate {
            Some(file) if is_directory(&file).map_err(cannot_open(path))? => {
                (SavedDirectory::passed(path, file), None)
            }
            Some(file) => (SavedDirectory::at(path), Some(File::from(file))),
            None if path.is_dir() => (SavedDirectory::at(path), None),
            None => {
                let file = File::open(path).map_err(cannot_open(path))?;
                (SavedDirectory::at(path), Some(file))
            }
        };
        let stream = stream.map(|file| SnapshotStream::open(StreamInput(file)));
        let stream = stream.transpose()?;
        let (description, state) = if let Some(stream) = &stream {
            read_machine(stream.state(), path)?
        } else {
            read_machine(directory.open(STATE_FILE)?, &directory.path_of(STATE_FILE))?
        };
        Ok(Self {
            description,
            state,
            directory,
            stream,
            parents: Vec::new(),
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
    /// passed files of the restore.
    #[must_use]
    pub fn with_parents(self, parents: Vec<PathBuf>) -> Self {
        Self { parents, ..self }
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
    /// the guest after the restore. The passed files in `provisions` can include the directories of
    /// the ancestors and a connection to the memory server. They are closed on return.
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
        // The files stay open until the machine has opened them again.
        let (disks, _open) = self.disks(&chain)?;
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
        let file = self.directory.open(WORKING_SET_FILE).ok()?;
        let page_count = self.description.memory_bytes / PAGE_SIZE;
        WorkingSet::read(file, self.description.id, page_count)
            .inspect_err(|error| {
                let path = self.directory.path_of(WORKING_SET_FILE);
                log::warn!("{} was ignored: {error}", path.display());
            })
            .ok()
    }

    /// Returns the files of the disks in the snapshot, and those that must stay open until the
    /// machine has opened them again.
    fn disks(&self, chain: &Chain<'_>) -> Result<(RestoredDisks, Vec<File>), RestoreError> {
        let mut disks = RestoredDisks::default();
        let mut kept = Vec::new();
        for saved in &self.description.disks {
            let mut known = self.state.spec.disks.iter();
            let disk = known.find(|disk| disk.id.as_ref() == Some(&saved.id));
            let Some(disk) = disk.filter(|disk| disk.has_overlay()) else {
                return Err(self.contradiction());
            };
            let mut paths = Vec::new();
            for ReopenableFile { path, open } in chain.disk_layers(&saved.id)?.files {
                if open.is_some() && disk.overlay.is_some() {
                    let id = saved.id.clone();
                    return Err(RestoreError::LayerNotPermanent { id });
                }
                paths.push(path);
                kept.extend(open);
            }
            disks.insert(saved.id.clone(), paths);
        }
        Ok((disks, kept))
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
    let (description, state) = read_state(file).map_err(|source| RestoreError::State {
        path: path.to_owned(),
        source,
    })?;
    if description.architecture != ARCH {
        let architecture = description.architecture;
        return Err(RestoreError::OtherArchitecture { architecture });
    }
    Ok((description, state))
}
