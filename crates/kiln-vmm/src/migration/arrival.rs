//! The destination of a migration, which receives a VM.
//!
//! The memory of the new guest is allocated before the source sends any of it, and the pages go
//! directly there. A disk with a temporary overlay arrives as an unnamed temporary file, which
//! exists as long as the VM. A persistent overlay that the source copies arrives in the file that
//! the spec names, see [`received_overlays`](super::received_overlays).

use std::collections::BTreeMap;
use std::env::consts::ARCH;
use std::fmt::Write;
use std::fs::File;
use std::io;
use std::ops::Range;
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use kiln_memory::{GuestMemory, IoBuffers};
use kiln_migration::{GuestState, MigrationError, MigrationSink, Refusal, TakenVm};
use kiln_snapshot::STATE_FILE;
use kiln_spec::{HostResources, SavedClock, SpecError, SpecOverrides, VmSpec};

use super::connection::Cancellation;
use super::early_allocation::EarlyAllocation;
use super::received_overlays::ReceivedOverlays;
use super::{MigrationConnection, Outline};
use crate::machine::{
    MemoryLayout, RestoredDisks, check_images, check_interrupt_state, check_spec,
};
use crate::snapshot::{TemporaryFile, read_machine};
use crate::{
    Action, ActionError, Groundwork, MachineError, PassedFiles, Provisions, RestoreError,
    RestoredMemory, Vm,
};

/// The connection to the source.
type Connection = kiln_migration::ArrivingVm<MigrationConnection, MigrationConnection>;

/// A VM that the source offers.
#[derive(Debug)]
#[must_use = "the source waits for an answer"]
pub struct ArrivingVm {
    /// The connection.
    connection: Connection,
    /// The outline.
    outline: Outline,
    /// The frequency of the guest's counters. Kiln 1.0 does not send it.
    counter_hz: Option<u64>,
    /// The changes of the host resources.
    overrides: SpecOverrides,
    /// The cancellation, if the migration can be cancelled on this side.
    cancellation: Option<Arc<Cancellation>>,
}

/// A VM that this process owns after its migration, but whose source does not know that yet.
#[derive(Debug)]
#[must_use = "the source waits for an answer"]
pub struct ArrivedVm {
    /// The paused VM.
    vm: Vm,
    /// The files of the copied overlays, which are removed unless the VM continues here. They are
    /// dropped after the VM, which has locked them.
    overlays: ReceivedOverlays,
    /// The connection.
    connection: TakenVm<MigrationConnection, MigrationConnection>,
}

impl ArrivingVm {
    /// Waits for the outline of a VM on this connection.
    ///
    /// # Errors
    ///
    /// Fails if the other side does not send a VM that this version can receive.
    pub fn receive(connection: File) -> Result<Self, RestoreError> {
        Self::receive_unless_cancelled(connection, None)
    }

    /// Like [`Self::receive`], but once the file `cancellation` is readable, this method and
    /// [`Self::take`] no longer wait for the contents of the VM, and fail.
    ///
    /// # Errors
    ///
    /// Fails like [`Self::receive`], and after a cancellation.
    pub fn receive_unless_cancelled(
        connection: File,
        cancellation: Option<OwnedFd>,
    ) -> Result<Self, RestoreError> {
        let is_wanted = Arc::new(AtomicBool::new(true));
        let connection = MigrationConnection::new(connection, is_wanted);
        let cancellation = cancellation.map(|file| Arc::new(Cancellation::new(file)));
        let connection = connection
            .map_err(MigrationError::from)?
            .cancelled_by(cancellation.clone());
        let (connection, offer) = Connection::receive(connection.clone(), connection)?;
        let outline: Outline = match serde_json::from_slice(&offer.outline) {
            Ok(outline) => outline,
            Err(error) => {
                let error = MigrationError::invalid_outline(&error);
                return Err(refused(connection, error.into()));
            }
        };
        if outline.architecture != ARCH {
            let architecture = outline.architecture;
            return Err(refused(
                connection,
                RestoreError::OtherArchitecture { architecture },
            ));
        }
        if let Err(error) = check_interrupt_state(outline.has_opaque_interrupt_state) {
            return Err(refused(connection, error.into()));
        }
        Ok(Self {
            connection,
            outline,
            counter_hz: offer.counter_hz,
            overrides: SpecOverrides::default(),
            cancellation,
        })
    }

    /// Returns the spec of the future VM.
    #[must_use]
    pub fn spec(&self) -> &VmSpec {
        &self.outline.spec
    }

    /// Changes the host resources of the future VM.
    ///
    /// # Errors
    ///
    /// Fails if an override refers to a device that the VM does not have.
    pub fn override_spec(&mut self, overrides: SpecOverrides) -> Result<(), SpecError> {
        overrides.apply_to(&mut self.outline.spec)?;
        self.overrides = overrides;
        Ok(())
    }

    /// Tells the source that this process cannot run the VM.
    pub fn refuse(self, code: &str, detail: &str) {
        self.connection.refuse(Refusal {
            code: code.to_owned(),
            detail: detail.to_owned(),
        });
    }

    /// Receives the contents of the VM, and takes it over from the source. Returns only after the
    /// guest has been paused on the source.
    ///
    /// # Errors
    ///
    /// Fails if this host cannot run the VM, or if the migration is interrupted. The guest then
    /// continues on the source.
    pub fn take(self, mut provisions: Provisions) -> Result<ArrivedVm, RestoreError> {
        let Self {
            mut connection,
            outline,
            counter_hz,
            overrides,
            cancellation,
        } = self;
        let contents = match Contents::prepare(&outline, &provisions.files) {
            Ok(contents) => contents,
            Err(error) => return Err(refused(connection, error)),
        };
        // The guest is paused while its state arrives, so everything else precedes it.
        let groundwork = provisions.groundwork.take();
        let groundwork = Groundwork::for_arriving_guest(
            groundwork,
            &outline.processor,
            counter_hz,
            &contents.memory,
        );
        provisions.groundwork = match groundwork {
            Ok(groundwork) => Some(groundwork),
            Err(error) => return Err(refused(connection, error.into())),
        };
        connection.accept()?;
        let (state, contents) = match contents.fill(&mut connection) {
            Ok(filled) => filled,
            Err(error) => return Err(refused(connection, error)),
        };
        // The source would not know whether the VM runs here, and would leave the guest paused.
        if let Some(cancellation) = cancellation {
            cancellation.end();
        }
        let connection = match connection.confirm() {
            Ok(connection) => connection,
            Err((connection, error)) => {
                drop(contents);
                return Err(refused(connection, error.into()));
            }
        };
        match contents.into_vm(&state, &overrides, provisions) {
            Ok((vm, overlays)) => Ok(ArrivedVm {
                vm,
                overlays,
                connection,
            }),
            Err(error) => {
                connection.refuse(refusal(&error));
                Err(error)
            }
        }
    }
}

impl ArrivedVm {
    /// Returns the VM.
    #[must_use]
    pub fn vm(&self) -> &Vm {
        &self.vm
    }

    /// Gives the VM back to the source, because it cannot run here. The source continues at once,
    /// so the caller must have removed all records of the VM.
    pub fn refuse(self, code: &str, detail: &str) {
        // The disk images must be unlocked before the source continues.
        drop(self.vm);
        let mut detail = detail.to_owned();
        // A confined thread cannot remove the files. Another attempt would fail because of them.
        for path in self.overlays.remove() {
            let _ = write!(
                detail,
                ". Delete the overlay {}, which remains at the destination, before another attempt",
                path.display()
            );
        }
        self.connection.refuse(Refusal {
            code: code.to_owned(),
            detail,
        });
    }

    /// Returns the VM, for work that must precede the resumption of the guest.
    pub fn vm_mut(&mut self) -> &mut Vm {
        &mut self.vm
    }

    /// Resumes the guest if it was running before the migration, and reports to the source that the
    /// VM is here.
    ///
    /// # Errors
    ///
    /// Fails if the guest cannot run. The caller must then [refuse](Self::refuse) the returned VM.
    pub fn go_on(self) -> Result<Vm, (Box<Self>, ActionError)> {
        let Self {
            mut vm,
            overlays,
            connection,
        } = self;
        if connection.guest() == GuestState::Running
            && let Err(error) = vm.act(Action::Resume)
        {
            let arrived = Self {
                vm,
                overlays,
                connection,
            };
            return Err((Box::new(arrived), error));
        }
        overlays.keep();
        vm.announce_networks();
        if let Err(error) = connection.take_over() {
            log::warn!("the source of the migration may not know that the VM runs here: {error}");
        }
        Ok(vm)
    }
}

/// The contents of a VM during their transfer.
struct Contents {
    /// The host resources in the outline, which were checked before the transfer.
    resources: HostResources,
    /// The address ranges of the memory.
    layout: MemoryLayout,
    /// The memory.
    memory: GuestMemory,
    /// The files for the disks with a temporary overlay, by their ID.
    disks: BTreeMap<String, TemporaryFile>,
    /// The ID of the current disk.
    current_disk: String,
    /// The persistent overlays that the source copies.
    overlays: ReceivedOverlays,
}

impl Contents {
    /// Checks the images, and allocates the memory.
    fn prepare(outline: &Outline, passed: &PassedFiles) -> Result<Self, RestoreError> {
        check_spec(&outline.spec)?;
        check_images(&outline.spec, passed, |disk| {
            outline.copies_overlay_of(disk)
        })?;
        let overlays = ReceivedOverlays::create(outline, passed)?;
        let mut disks = BTreeMap::new();
        for disk in &outline.spec.disks {
            if let Some(directory) = &disk.temporary_overlay {
                let id = disk.id.clone().unwrap_or_default();
                let file = passed.directory(directory);
                let file = file.and_then(|directory| TemporaryFile::create(&directory));
                let file = file.map_err(|source| not_stored(&id, source))?;
                disks.insert(id, file);
            }
        }
        let layout = MemoryLayout::of_guest(&outline.spec, outline.memory.as_ref())?;
        let memory = layout.allocate()?;
        memory.open_page_table();
        Ok(Self {
            resources: outline.spec.host_resources(),
            layout,
            memory,
            disks,
            current_disk: String::new(),
            overlays,
        })
    }

    /// Receives all contents. On return, the copied overlays are durable. Returns the machine state
    /// too.
    fn fill(mut self, connection: &mut Connection) -> Result<(Vec<u8>, Self), RestoreError> {
        let allocation = EarlyAllocation::begin(&self.layout, &self.memory);
        let state = connection.read_contents(&mut self)?;
        self.overlays.complete()?;
        // The guest is paused now, so all processors allocate the rest.
        drop(allocation);
        self.layout.prefault(&self.memory)?;
        Ok((state, self))
    }

    /// Creates the VM with this state.
    fn into_vm(
        self,
        state: &[u8],
        overrides: &SpecOverrides,
        provisions: Provisions,
    ) -> Result<(Vm, ReceivedOverlays), RestoreError> {
        let (description, mut state) = read_machine(state, Path::new(STATE_FILE))?;
        overrides
            .apply_to(&mut state.spec)
            .map_err(MachineError::from)?;
        if overrides.lifecycle.deadline.is_some() {
            state.time_to_deadline_ms = None;
        }
        if MemoryLayout::of_state(&state)? != self.layout {
            let error = MigrationError::Damaged("the memory differs from that in the outline");
            return Err(error.into());
        }
        // Rate limits and other settings can change during the transfer. The source removes devices
        // that the guest has released only afterwards. Everything else was checked with the spec in
        // the outline.
        if !state.spec.host_resources().are_covered_by(&self.resources) {
            let problem = "the host resources differ from those in the outline";
            return Err(MigrationError::Damaged(problem).into());
        }
        self.overlays.check_spec(&state.spec)?;
        let mut layers = RestoredDisks::default();
        for (id, file) in &self.disks {
            layers.insert(id.clone(), vec![file.path.clone()]);
        }
        let memory = RestoredMemory::from_stream(self.memory, description.id);
        let clock = SavedClock::CatchUp;
        // The temporary files are unlinked on return. The VM has them open.
        let vm = Vm::restore(state, memory, layers, clock, provisions)?;
        Ok((vm, self.overlays))
    }
}

impl MigrationSink<MigrationConnection> for Contents {
    type Error = RestoreError;

    fn read_memory(
        &mut self,
        parts: &[Range<u64>],
        start: &[u8],
        connection: &mut MigrationConnection,
    ) -> Result<(), RestoreError> {
        let mut buffers = IoBuffers::new(self.memory.clone());
        for part in parts {
            buffers.push_part_of_whole_file(part.clone())?;
        }
        buffers.advance(buffers.fill_from(start, &mut [])?);
        let received = connection.receive(&mut buffers);
        Ok(received.map_err(MigrationError::from)?)
    }

    fn clear_memory(&mut self, part: Range<u64>) -> Result<(), RestoreError> {
        let bytes = part.end.saturating_sub(part.start);
        Ok(self.memory.clear_part_of_whole_file(part.start, bytes)?)
    }

    fn write_sectors(
        &mut self,
        disk: u32,
        sectors: Range<u64>,
        data: &[u8],
    ) -> Result<(), RestoreError> {
        self.overlays.write(disk, sectors, data)
    }

    fn clear_sectors(&mut self, disk: u32, sectors: Range<u64>) -> Result<(), RestoreError> {
        self.overlays.clear(disk, sectors)
    }

    fn sync_sectors(&mut self) -> Result<(), RestoreError> {
        self.overlays.commit()
    }

    fn begin_disk(&mut self, id: &str, bytes: u64) -> Result<(), RestoreError> {
        id.clone_into(&mut self.current_disk);
        self.change_disk(|file| file.set_len(bytes))
    }

    fn write_disk(&mut self, position: u64, data: &[u8]) -> Result<(), RestoreError> {
        self.change_disk(|file| file.write_all_at(data, position))
    }
}

impl Contents {
    /// Changes the file of the current disk.
    fn change_disk(
        &self,
        change: impl FnOnce(&File) -> io::Result<()>,
    ) -> Result<(), RestoreError> {
        let id = &self.current_disk;
        let disk = self.disks.get(id).ok_or(io::ErrorKind::NotFound.into());
        let changed = disk.and_then(|disk| change(&disk.file));
        changed.map_err(|source| not_stored(id, source))
    }
}

/// Tells the source why its VM cannot run here, and returns the error.
fn refused(connection: Connection, error: RestoreError) -> RestoreError {
    connection.refuse(refusal(&error));
    error
}

/// Returns the message to the source for an error.
fn refusal(error: &RestoreError) -> Refusal {
    Refusal {
        code: error.code().to_string(),
        detail: error.to_string(),
    }
}

/// Returns the error for a disk whose contents cannot be stored.
fn not_stored(id: &str, source: io::Error) -> RestoreError {
    RestoreError::DiskNotStored {
        disk: format!("the disk `{id}`"),
        source,
    }
}

#[cfg(test)]
mod invalid_outlines;
#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests;
