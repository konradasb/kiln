//! The parts of a machine except the vCPUs, and the operations on them that do not depend on the
//! state of the vCPUs.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::mem;
use std::net::Ipv4Addr;
use std::os::fd::BorrowedFd;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use kiln_block::ChangesSince;
use kiln_host_network::HostRules;
use kiln_hypervisor::Hypervisor;
use kiln_memory::{GuestMemory, MemoryState};
use kiln_rate_limit::RateLimit;
use kiln_spec::{DiskSpec, VmSpec};

use super::address_limit::AddressLimit;
use super::architecture::{GuestProcessors, PauseStart, StoppedClocks, end_pause};
use super::board::Board;
use super::connected_console::ConnectedConsole;
use super::host_sleep::{HostSleep, PauseLength};
use super::hotplug::EjectedDisks;
use super::loader::{LateFiles, Loader};
use super::memory_changes::MemoryChanges;
use super::pager::Pager;
use super::workers::Workers;
use super::working_set::{EarlyUse, ReadAhead};
use super::{IoDevices, MachineError, MemoryDevices, PausedMachine};
use crate::console::{AttachError, ConsoleClient};
use crate::events::{EventSender, MachineEvents};
use crate::snapshot::SnapshotTarget;
use crate::vcpus::PAUSE_TIMEOUT;
use crate::{PausedVcpus, RunningVcpus};

/// The time limit for the devices of a failed machine to complete their requests. A device that
/// caused the failure has already exceeded a longer limit, and the others need far less time.
pub(super) const RESCUE_DEADLINE: Duration = Duration::from_secs(1);

/// The parts of a machine except the vCPUs. They do not depend on the state of the vCPUs.
pub(crate) struct Parts {
    /// The spec, including all generated values.
    pub(super) spec: VmSpec,
    /// The processors, as the guest knows them.
    pub(super) processors: GuestProcessors,
    /// The physical address size of the guest, which limits the images of new pmem devices.
    pub(super) address_limit: AddressLimit,
    /// The saved clocks of a restored guest, until it runs.
    pub(super) stopped_clocks: Option<StoppedClocks>,
    /// The start of the current pause, if the guest has run.
    pub(super) paused_at: Option<PauseStart>,
    /// The sleep of the host that the clocks of the guest lack.
    pub(super) host_sleep: HostSleep,
    /// The receiver of machine events.
    pub(super) events: MachineEvents,
    /// The sender of machine events, for new devices.
    pub(super) sender: EventSender,
    /// The board, with the devices and their connections to the guest.
    pub(super) board: Board,
    /// The devices for the guest's I/O.
    pub(super) io_devices: IoDevices,
    /// The devices for the guest's memory.
    pub(super) memory_devices: MemoryDevices,
    /// The disks that the guest has ejected, but whose overlays were not complete.
    pub(super) ejected_disks: EjectedDisks,
    /// The errors of the overlays that lack the last writes, for the disks that were removed in a
    /// reset, until the VM asks for them.
    pub(super) lost_writes: Vec<MachineError>,
    /// The workers for new devices.
    pub(super) workers: Workers,
    /// The hypervisor, for forks of this machine.
    pub(super) hypervisor: Arc<dyn Hypervisor>,
    /// The loader of the boot files. It is dropped after the devices, because it then closes
    /// `late_files`.
    pub(super) loader: Loader,
    /// The firewall rules on the host for automatic networks, by the ID of the network card.
    pub(super) host_rules: BTreeMap<String, HostRules>,
    /// The addresses at which the host reaches the guest, by the ID of the network card.
    pub(super) addresses: BTreeMap<String, Ipv4Addr>,
    /// The console, if there is one.
    pub(super) console: Option<ConnectedConsole>,
    /// The files that the loader closes while this thread closes the VM. The console has the last
    /// reference to the VM, so this field is dropped after it.
    pub(super) late_files: LateFiles,
    /// The files for a crash dump or a snapshot after a panic of the guest, if there are any. They
    /// are closed after a complete snapshot.
    pub(super) panic_target: Option<Arc<SnapshotTarget>>,
    /// The tracking of changed memory pages since a snapshot, if enabled.
    pub(super) changes: Option<MemoryChanges>,
    /// The changed blocks of each disk before a failed snapshot. They are added to the later
    /// changes when the devices are next at rest. This list is empty in all other cases.
    pub(super) earlier_disk_changes: Vec<Option<ChangesSince>>,
    /// The pager, if the guest was restored and some of its memory may be missing. It is dropped
    /// last, because the devices may still access missing pages.
    pub(super) pager: Option<Pager>,
    /// The pages to read before their first access, until the guest runs.
    pub(super) read_ahead: Option<Arc<ReadAhead>>,
    /// The working set of the guest, if known.
    pub(super) early_use: EarlyUse,
    /// The vCPUs that a debugger keeps stopped, by index.
    pub(super) held_vcpus: Vec<usize>,
    /// Whether the hypervisor still logs the writes of the guest although nothing needs the log.
    pub(super) is_log_unused: Cell<bool>,
}

impl Parts {
    /// Replaces the spec for snapshots and forks. The caller has already changed the devices.
    pub(crate) fn set_spec(&mut self, spec: VmSpec) {
        self.spec = spec;
    }

    /// Reports an event as a device or a vCPU does.
    #[cfg(test)]
    #[cfg(target_os = "linux")]
    pub(crate) fn send_event(&self, event: crate::MachineEvent) {
        self.sender.send(event);
    }

    /// Returns the spec, including all generated values.
    pub(crate) fn spec(&self) -> &VmSpec {
        &self.spec
    }

    /// Returns the addresses at which the host reaches the guest, by the ID of the network card.
    pub(crate) fn addresses(&self) -> &BTreeMap<String, Ipv4Addr> {
        &self.addresses
    }

    /// Returns the devices for the guest's I/O.
    pub(crate) fn io_devices(&self) -> &IoDevices {
        &self.io_devices
    }

    /// Returns the devices for the guest's memory.
    pub(crate) fn memory_devices(&self) -> &MemoryDevices {
        &self.memory_devices
    }

    /// Returns the working set of the guest, if known.
    pub(crate) fn early_use(&self) -> &EarlyUse {
        &self.early_use
    }

    /// Changes the rate limit of the console, if there is one.
    pub(crate) fn change_console_limit(&self, limit: RateLimit) {
        if let Some(console) = &self.console {
            console.change_limit(limit);
        }
    }

    /// Returns the guest memory.
    pub(crate) fn memory(&self) -> &GuestMemory {
        self.board.memory()
    }

    /// Returns the receiver of machine events.
    pub(crate) fn events(&self) -> &MachineEvents {
        &self.events
    }

    /// Returns whether the guest kernel has panicked since the boot.
    pub(crate) fn has_panicked(&self) -> bool {
        self.board.has_panicked()
    }

    /// Returns whether a device may be waiting for a resource that the host lacked.
    pub(crate) fn has_waiting_devices(&self) -> bool {
        self.board.has_waiting_devices()
    }

    /// Starts the devices that are waiting for a resource of the host.
    pub(crate) fn start_waiting_devices(&self) {
        self.board.start_waiting_devices();
    }

    /// Attaches a client to the console, if there is one.
    pub(crate) fn attach_console(&self, client: ConsoleClient) -> Result<(), AttachError> {
        let console = self.console.as_ref().ok_or(AttachError::NoConsole)?;
        console.attach(client)
    }

    /// Returns the length of the current pause.
    pub(super) fn pause_length(&self) -> PauseLength {
        let since = self.paused_at.as_ref();
        since.map_or_else(PauseLength::default, |since| PauseLength {
            counted: since.elapsed(),
            asleep: self.host_sleep.missed(),
        })
    }

    /// Returns the file that is readable after the host has slept, if there is one.
    pub(crate) fn wake_alarm(&self) -> Option<BorrowedFd<'_>> {
        self.host_sleep.alarm()
    }

    /// Resets the file of [`Self::wake_alarm`], and returns whether the clocks of the guest lack a
    /// sleep of the host. A pause corrects them.
    pub(crate) fn has_missed_sleep(&mut self) -> bool {
        self.host_sleep.reset_alarm();
        !self.host_sleep.missed().is_zero()
    }

    /// Lets a test continue as if the host had slept.
    #[cfg(test)]
    #[cfg(target_os = "macos")]
    pub(crate) fn simulate_sleep(&mut self, time: Duration) {
        self.host_sleep.simulate(time);
    }

    /// Returns the time limit for the pause of the vCPUs, if this pause has already waited for some
    /// time.
    ///
    /// A signal does not always interrupt a vCPU that waits for missing memory: KVM on aarch64 has
    /// no support for it, and on `x86_64` KVM itself can be the one that accesses the memory. Such
    /// a vCPU pauses when the memory arrives, or when the pager gives up. Both happen within the
    /// time limit of the memory server.
    pub(super) fn pause_timeout(&self, waited: Duration) -> Duration {
        let of_server = self.server_timeout().unwrap_or_default();
        PAUSE_TIMEOUT.saturating_add(of_server.saturating_sub(waited))
    }

    /// Returns the time limit of the memory server, while some of the guest memory is missing.
    pub(super) fn server_timeout(&self) -> Option<Duration> {
        self.pager.as_ref()?.server_timeout(self.board.memory())
    }

    /// Returns whether some of the guest memory is missing.
    pub(crate) fn is_restoring(&self) -> bool {
        matches!(self.board.memory().state(), MemoryState::Restoring { .. })
    }

    /// Declares the memory that a memory server has not provided yet as lost, so that no thread
    /// waits for it any more.
    ///
    /// All vCPUs must have been interrupted, and must not run again before [`Self::reset`]. The
    /// devices detect the loss, and fail the requests that need this memory.
    pub(super) fn give_up_missing_memory(&self) {
        if let Some(pager) = &self.pager {
            pager.give_up(self.board.memory());
        }
    }

    /// Notifies the pager that no vCPU is running.
    pub(super) fn report_halt(&self) {
        if let Some(pager) = &self.pager {
            pager.guest_has_halted();
        }
    }

    /// Resets the devices after their outstanding requests, and removes those that the guest was to
    /// release. The guest must be paused and must not continue. Nothing accesses the guest memory
    /// afterwards, so missing pages are no longer necessary.
    pub(super) fn reset(&mut self) -> Result<(), MachineError> {
        self.remove_leaving();
        // A busy device stays. Only the reset of the board ends its requests.
        let busy = self.board.leaving();
        // A device may be waiting for missing memory.
        let (memory, pager) = (self.board.memory().clone(), self.pager.as_ref());
        let unblock = || pager.is_some_and(|pager| pager.give_up(&memory));
        let reset = self.board.reset(unblock);
        reset.map_err(|error| self.with_name(error))?;
        self.unplug_before_reset(busy);
        self.io_devices.forget_guest();
        self.memory_devices.reset()?;
        self.pager = None;
        self.stopped_clocks = None;
        self.read_ahead = None;
        self.early_use = EarlyUse::Unknown("the guest has rebooted since the restore");
        // The next guest boots with empty memory, so nothing is missing.
        self.board.memory().declare_whole();
        Ok(())
    }

    /// Writes all data of the guest to the overlays, including data that the guest has not flushed.
    /// The devices must be at rest. This method waits for the completion.
    ///
    /// # Errors
    ///
    /// Fails after the writes to all disks if one of the overlays is incomplete.
    pub(super) fn write_disks(&self) -> Result<(), MachineError> {
        self.write_disks_except(&[])
    }

    /// Like [`Self::write_disks`], but leaves out the disks at these indexes, which need not be at
    /// rest.
    fn write_disks_except(&self, excluded: &[usize]) -> Result<(), MachineError> {
        let disks = self.io_devices.disks.iter().enumerate();
        let disks = disks.filter(|(index, _)| !excluded.contains(index));
        let writers = disks.map(|(index, disk)| (index, disk.disk_writer()));
        let (indexes, writers): (Vec<_>, Vec<_>) =
            writers.filter(|(_, writer)| writer.has_changes()).unzip();
        let results = if writers.is_empty() {
            Vec::new()
        } else {
            self.loader.write_disks(writers).wait()?
        };
        let errors = indexes
            .into_iter()
            .zip(results)
            .filter_map(|(index, result)| {
                let spec = self.spec.disks.get(index)?;
                Some(last_writes_lost(spec, result.err()?))
            });
        let mut errors = errors.chain(self.lost_writes());
        let first = errors.next();
        for error in errors {
            log::warn!("{error}");
        }
        first.map_or(Ok(()), Err)
    }

    /// Returns an error for each disk without an overlay and each pmem device that has lost writes
    /// of the guest. The guest may have continued after the error of its flush, but the files must
    /// not count as complete.
    fn lost_writes(&self) -> impl Iterator<Item = MachineError> {
        let disks = self.io_devices.disks.iter().zip(&self.spec.disks);
        let disks = disks.filter_map(|(disk, spec)| {
            let source = disk.check_flushes().err()?;
            Some(writes_lost("disk", spec.id.as_ref(), &spec.path, source))
        });
        let pmem = self.io_devices.pmem.iter().zip(&self.spec.pmem);
        let pmem = pmem.filter_map(|(device, spec)| {
            let source = device.image().check_syncs().err()?;
            let id = spec.id.as_ref();
            Some(writes_lost("pmem device", id, &spec.path, source))
        });
        disks.chain(pmem)
    }

    /// Writes the data of the guest to the overlays before the machine is dropped because of an
    /// error. The vCPUs must be paused or interrupted, so that the guest submits no more requests.
    ///
    /// The devices have the time `limit` to complete their requests. A disk that needs longer keeps
    /// only the data that the guest has flushed. The other disks do not depend on this disk.
    pub(super) fn rescue_disks(&mut self, limit: Duration) {
        if let Err(error) = self.try_rescue_disks(limit) {
            log::warn!("cannot write the last data of the guest to its overlays: {error}");
        }
    }

    /// Like [`Self::rescue_disks`], but returns the error of the host for a disk without
    /// outstanding requests.
    pub(super) fn try_rescue_disks(&mut self, limit: Duration) -> Result<(), MachineError> {
        if self.spec.disks.iter().all(|disk| disk.overlay.is_none()) {
            return self.lost_writes().next().map_or(Ok(()), Err);
        }
        self.board.abandon_requests();
        // The end of a stuck device can take long, so the disks are written before the devices end.
        let paused = self.board.pause_transports(limit);
        // The disks are the first devices of a machine.
        let stuck = paused.iter().enumerate();
        let stuck: Vec<_> = stuck
            .filter(|(_, (_, result))| result.is_err())
            .map(|(position, _)| position)
            .collect();
        self.write_disks_except(&stuck)
    }

    /// Loads the boot files again, and sets the vCPUs to the entry point.
    pub(super) fn boot(mut self, vcpus: PausedVcpus) -> Result<PausedMachine, MachineError> {
        // The number may have changed since the reset of the board.
        if let Some(controller) = self.board.processor_controller() {
            controller.reset();
        }
        self.loader.load_again(self.spec.cpu.count);
        let entry = self.loader.wait();
        let entry = entry.inspect_err(|_| self.rescue_disks(RESCUE_DEADLINE))?;
        // The disks of the previous guest have no unwritten data after a power-off, but may have
        // some after a reboot.
        let vcpus = vcpus.reset(move |first| entry.apply(first));
        let vcpus = vcpus.inspect_err(|_| self.rescue_disks(RESCUE_DEADLINE))?;
        Ok(PausedMachine { vcpus, parts: self })
    }

    /// Starts the vCPUs that the guest may use. After an error, the threads of all vCPUs have
    /// ended.
    pub(super) fn resume(&mut self, mut vcpus: PausedVcpus) -> Result<RunningVcpus, MachineError> {
        self.loader.go_on();
        vcpus.start_threads()?;
        self.loader.wait_until_confined()?;
        self.board.grant_memory()?;
        self.end_unused_log();
        let (vm, memory) = (&*self.board.vm, self.board.memory());
        let mut vcpus = if let Some(clocks) = self.stopped_clocks.take() {
            self.board.notify_of_identity();
            self.host_sleep.note_correct_clocks();
            clocks.start(vm, vcpus, memory)?
        } else if self.paused_at.is_some() {
            let pause = self.pause_length();
            self.host_sleep.note_known(pause.asleep);
            end_pause(vm, vcpus, pause, memory)?
        } else {
            self.host_sleep.note_correct_clocks();
            vcpus
        };
        self.host_sleep.set_alarm();
        self.paused_at = None;
        self.io_devices.end_pause();
        if let Some(read_ahead) = self.read_ahead.take() {
            // Otherwise this thread, the loader and the first vCPU would compete for CPUs, which
            // delays a restored guest by about 1 ms.
            self.board.place_doorbells();
            self.loader.read_ahead(read_ahead);
        }
        vcpus.withhold_except(self.vcpus_of_guest())?;
        vcpus.wait_until_ready()?;
        if self.is_restoring() {
            // KVM waits for all running vCPUs here, which can wait for missing memory. After a loss
            // of the memory, this thread could then not stop them.
            self.board.place_doorbells();
        }
        // The steps above can wait for missing memory. The pager releases it after a loss, but only
        // until this signal.
        if let Some(pager) = &self.pager {
            pager.guest_will_run();
        }
        if let Err(error) = self.board.memory().check_content() {
            self.report_halt();
            return Err(error.into());
        }
        let vcpus = vcpus.resume_only(self.usable_vcpus())?;
        // KVM needs about 0.1 ms for each doorbell, and the guest does not need to wait for them.
        self.board.place_doorbells();
        Ok(vcpus)
    }
}

/// The vCPUs have already been dropped at this point.
impl Drop for Parts {
    fn drop(&mut self) {
        self.report_halt();
        for network in &self.io_devices.networks {
            self.late_files.add(network.link());
        }
        self.late_files.add(mem::take(&mut self.host_rules));
        self.loader.close_at_end(&self.late_files);
    }
}

impl fmt::Debug for Parts {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut parts = formatter.debug_struct("Parts");
        parts.field("spec", &self.spec).finish_non_exhaustive()
    }
}

/// Returns the error for an overlay that lacks the last writes of the guest.
pub(super) fn last_writes_lost(disk: &DiskSpec, source: io::Error) -> MachineError {
    MachineError::LastWritesLost {
        id: disk.id.clone().unwrap_or_default(),
        path: disk.overlay.clone().unwrap_or_else(|| disk.path.clone()),
        source,
    }
}

/// Returns the error for an image that may lack writes of the guest.
fn writes_lost(kind: &str, id: Option<&String>, path: &Path, source: io::Error) -> MachineError {
    MachineError::WritesLost {
        device: format!("{kind} `{}`", id.map_or("", String::as_str)),
        path: path.to_owned(),
        source,
    }
}
