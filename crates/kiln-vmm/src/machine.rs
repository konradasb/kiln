//! A complete machine, created from a spec.

#[cfg(target_arch = "aarch64")]
mod aarch64;
mod address_limit;
mod assembly;
mod board;
mod connected_console;
mod debugging;
mod disk_files;
mod empty_vm;
mod error;
mod error_code;
mod forking;
mod free_memory;
mod handover;
mod host_files;
mod host_hypervisor;
mod host_support;
mod hotplug;
mod image_check;
mod interrupt_input;
mod io_devices;
mod large_bar_window;
mod layer_merge;
mod live_copy;
mod loader;
mod memory_changes;
mod memory_devices;
mod memory_layout;
mod overlay_copies;
mod pager;
mod panic_target;
mod parts;
mod passed_files;
mod planned;
mod pmem_files;
mod processor_hotplug;
mod provisions;
mod rate_limits;
mod resting;
mod restored_disks;
mod restored_memory;
mod saving;
mod shares;
mod state;
mod vcpu_threads;
mod virtio_devices;
mod workers;
mod working_set;
#[cfg(target_arch = "x86_64")]
mod x86_64;

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use kiln_memory::GuestMemory;
use kiln_spec::VmSpec;

pub use architecture::platform;
pub(crate) use architecture::{MACHINE, ProcessorDescription};
pub(crate) use debugging::DebuggedGuest;
pub(crate) use disk_files::receive_overlay;
pub use disk_files::{DiskFiles, OverlayFiles};
pub use error::MachineError;
pub(crate) use error_code::of_disk as code_of_disk_error;
pub use forking::{Child, ChildMain, ChildNetwork, ChildVsock};
#[cfg(target_os = "macos")]
pub use forking::{MainOfChildren, set_main_of_children};
pub(crate) use forking::{confine_with_helper, settle, settle_in_the_background};
pub(crate) use free_memory::HintedMemory;
pub use host_hypervisor::open_hypervisor;
pub use host_support::HostFeature;
pub(crate) use host_support::check_interrupt_state;
pub use hotplug::BackEndFiles;
pub(crate) use hotplug::UnpluggedDevice;
pub(crate) use image_check::check_images;
pub(crate) use io_devices::IoDevices;
pub(crate) use layer_merge::LayerMerge;
pub(crate) use live_copy::{LiveCopy, LiveCopyStep};
pub(crate) use memory_devices::{MemoryDevices, MemoryGrowth};
pub(crate) use memory_layout::GrownMemory;
pub use memory_layout::MemoryLayout;
pub(crate) use parts::Parts;
pub use passed_files::PassedFiles;
pub(crate) use planned::PlannedMachine;
pub use pmem_files::PmemError;
pub use provisions::{Groundwork, Provisions, Urgency};
pub(crate) use rate_limits::limit as limit_of_spec;
pub use resting::RestingMachine;
pub use restored_disks::RestoredDisks;
pub(crate) use restored_memory::NOT_RESTORED;
pub use restored_memory::RestoredMemory;
pub(crate) use saving::{BackgroundSnapshot, SavingMachine};
pub use state::MachineState;
pub use virtio_devices::new_host_network;

use crate::VcpuActivity;
use crate::console::{AttachError, ConsoleClient};
use crate::events::MachineEvents;
use crate::vcpus::RELEASE_TIMEOUT;
use crate::{PauseProgress, PausedVcpus, RunningVcpus};
#[cfg(target_arch = "aarch64")]
use aarch64 as architecture;
use architecture::{PauseStart, end_pause};
use board::REST_DEADLINE;
use parts::RESCUE_DEADLINE;
#[cfg(target_arch = "x86_64")]
use x86_64 as architecture;

/// A machine whose vCPUs are paused.
#[derive(Debug)]
pub struct PausedMachine {
    /// The vCPUs. They are dropped first, because they use the other parts.
    vcpus: PausedVcpus,
    /// All other parts.
    parts: Parts,
}

/// A machine whose vCPUs are running. Dropping it stops the guest immediately.
#[derive(Debug)]
pub struct RunningMachine {
    /// The vCPUs. They are dropped first, because they use the other parts.
    vcpus: RunningVcpus,
    /// All other parts.
    parts: Parts,
}

/// A machine that is powered off. It keeps its files and devices, so that a confined thread, which
/// cannot open files, can start it again. It uses no guest memory.
#[derive(Debug)]
pub(crate) struct StoppedMachine {
    /// The vCPUs. They are dropped first, because they use the other parts.
    vcpus: PausedVcpus,
    /// All other parts.
    parts: Parts,
}

impl PausedMachine {
    /// Returns the addresses at which the host reaches the guest, by the ID of the network card.
    /// Only networks that Kiln manages have one.
    pub(crate) fn addresses(&self) -> &BTreeMap<String, Ipv4Addr> {
        &self.parts.addresses
    }

    /// Creates the machine for a spec. This method detects all errors in the spec. [`Self::resume`]
    /// performs slow operations.
    ///
    /// The devices in the spec must have IDs ([`VmSpec::name_devices`]).
    ///
    /// # Errors
    ///
    /// Fails if the spec is invalid, or if the host cannot provide the required resources.
    pub fn new(mut spec: VmSpec, provisions: impl Into<Provisions>) -> Result<Self, MachineError> {
        PlannedMachine::new(&mut spec, provisions)?.assemble(spec)
    }

    /// Opens the files of a machine and checks its boot files. The devices and vCPUs are created
    /// later ([`PlannedMachine::assemble`]). The generated values are added to `spec`.
    ///
    /// # Errors
    ///
    /// Fails if the spec is invalid, or if the host cannot provide the required resources.
    pub(crate) fn plan(
        spec: &mut VmSpec,
        provisions: impl Into<Provisions>,
    ) -> Result<PlannedMachine, MachineError> {
        let mut planned = PlannedMachine::new(spec, provisions)?;
        planned.check_boot_files()?;
        Ok(planned)
    }

    /// Returns the spec, including all generated values.
    #[must_use]
    pub fn spec(&self) -> &VmSpec {
        &self.parts.spec
    }

    /// Attaches a client to the console.
    pub(crate) fn attach_console(&self, client: ConsoleClient) -> Result<(), AttachError> {
        self.parts.attach_console(client)
    }

    /// Returns whether the guest kernel has panicked since the boot.
    pub(crate) fn has_panicked(&self) -> bool {
        self.parts.board.has_panicked()
    }

    /// Returns the receiver of machine events. There may be events from immediately before the
    /// pause.
    #[must_use]
    pub fn events(&self) -> &MachineEvents {
        &self.parts.events
    }

    /// Returns the guest memory.
    pub(crate) fn memory(&self) -> &GuestMemory {
        self.parts.board.memory()
    }

    /// Returns the machine without its vCPUs.
    pub(crate) fn parts(&self) -> &Parts {
        &self.parts
    }

    /// Returns the machine without its vCPUs, for changes.
    pub(crate) fn parts_mut(&mut self) -> &mut Parts {
        &mut self.parts
    }

    /// Returns the activity of each vCPU.
    pub(crate) fn vcpu_activity(&self) -> Vec<VcpuActivity> {
        self.vcpus.activity()
    }

    /// Resets the machine for a reboot of the guest. Clients stay attached to the console.
    ///
    /// # Errors
    ///
    /// Fails if a device does not come to rest, or if the boot files can no longer be read. The
    /// machine is dropped in these cases, like in [`Self::turn_off`].
    pub(crate) fn restart(mut self) -> Result<Self, MachineError> {
        self.parts.reset_or_rescue()?;
        let released = self.parts.io_devices.release_memory(&self.parts.spec);
        released.inspect_err(|_| self.parts.rescue_disks(RESCUE_DEADLINE))?;
        self.parts.boot(self.vcpus)
    }

    /// Powers the machine off. When this method returns, all output of the guest has been written,
    /// and all its disk writes have reached the host.
    ///
    /// # Errors
    ///
    /// Fails if a device does not come to rest. The machine is dropped in this case, after the
    /// writes of the guest have reached the overlays of the other disks.
    pub(crate) fn turn_off(mut self) -> Result<StoppedMachine, MachineError> {
        if let Some(console) = &mut self.parts.console {
            console.stop();
        }
        self.parts.reset_or_rescue()?;
        self.parts.write_disks()?;
        self.parts.io_devices.release_memory(&self.parts.spec)?;
        self.parts.loader.clear_memory();
        Ok(StoppedMachine {
            vcpus: self.vcpus,
            parts: self.parts,
        })
    }

    /// Starts the remaining work of a boot in other threads, without waiting for them. These
    /// threads compete with the caller for CPUs and for the lock of the address space, so the
    /// caller should do urgent work first, such as the response to a client. [`Self::resume`] calls
    /// this method too.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot create a thread.
    pub(crate) fn prepare_to_run(&mut self) -> Result<(), MachineError> {
        self.parts.loader.go_on();
        Ok(self.vcpus.start_threads()?)
    }

    /// Registers the doorbells of the devices with the hypervisor. [`Self::resume`] does the same
    /// after the guest has started.
    pub(crate) fn place_doorbells(&self) {
        self.parts.board.place_doorbells();
    }

    /// Starts the vCPUs that the guest may use.
    ///
    /// # Errors
    ///
    /// Fails if a thread cannot be confined. For a restored guest, also fails if its memory can no
    /// longer be read, or if its clocks cannot be set. The machine is dropped in these cases.
    pub fn resume(mut self) -> Result<RunningMachine, MachineError> {
        self.prepare_to_run()?;
        self.parts.loader.wait_until_confined()?;
        self.parts.board.grant_memory()?;
        if let Some(pager) = &self.parts.pager {
            pager.guest_will_run();
        }
        if let Err(error) = self.parts.board.memory().check_content() {
            self.parts.report_halt();
            return Err(error.into());
        }
        let mut vcpus = match self.parts.stopped_clocks.take() {
            Some(clocks) => {
                self.parts.board.notify_of_identity();
                clocks.start(&*self.parts.board.vm, self.vcpus, self.parts.board.memory())?
            }
            None => end_pause(
                &*self.parts.board.vm,
                self.vcpus,
                self.parts.pause_length(),
                self.parts.board.memory(),
            )?,
        };
        self.parts.paused_at = None;
        self.parts.io_devices.end_pause();
        if let Some(read_ahead) = self.parts.read_ahead.take() {
            // Otherwise this thread, the loader and the first vCPU would compete for CPUs, which
            // delays a restored guest by about 1 ms.
            self.parts.board.place_doorbells();
            self.parts.loader.read_ahead(read_ahead);
        }
        vcpus.withhold_except(self.parts.vcpus_of_guest())?;
        let vcpus = vcpus.resume_only(self.parts.usable_vcpus())?;
        // KVM needs about 0.1 ms for each doorbell, and the guest does not need to wait for them.
        self.parts.board.place_doorbells();
        Ok(RunningMachine {
            vcpus,
            parts: self.parts,
        })
    }
}

impl StoppedMachine {
    /// Returns the machine without its vCPUs.
    pub(crate) fn parts(&self) -> &Parts {
        &self.parts
    }

    /// Returns the machine without its vCPUs, for changes.
    pub(crate) fn parts_mut(&mut self) -> &mut Parts {
        &mut self.parts
    }

    /// Returns the activity of each vCPU.
    pub(crate) fn vcpu_activity(&self) -> Vec<VcpuActivity> {
        self.vcpus.activity()
    }

    /// Powers the machine on, ready to boot.
    ///
    /// # Errors
    ///
    /// Fails if the boot files can no longer be read. The machine is dropped in this case.
    pub(crate) fn turn_on(mut self) -> Result<PausedMachine, MachineError> {
        // These are events of the previous guest, such as a second reset.
        while self.parts.events.take().is_some() {}
        if let Some(console) = &mut self.parts.console {
            console.start();
        }
        self.parts.boot(self.vcpus)
    }
}

impl RunningMachine {
    /// Presses the power button. The guest decides how to react.
    pub(crate) fn press_power_button(&self) {
        self.parts.board.press_power_button();
    }

    /// Pauses the vCPUs.
    ///
    /// The devices still complete the outstanding requests of the guest, and receive packets while
    /// the guest's buffers have space. A slow disk therefore does not delay the pause.
    ///
    /// # Errors
    ///
    /// Fails if a vCPU does not stop. The machine is dropped in this case, after the writes of the
    /// guest have reached the overlays.
    pub fn pause(self) -> Result<PausedMachine, MachineError> {
        self.pause_within(Duration::MAX)
    }

    /// Like [`Self::pause`], but waits for the memory server at most for this time.
    ///
    /// The memory that is still missing then counts as lost ([`GuestMemory::check_content`]), and
    /// its vCPUs pause. The machine cannot resume, but it can be powered off and on again. A vCPU
    /// that is blocked for another reason has [`RELEASE_TIMEOUT`] left.
    pub(crate) fn pause_within(mut self, limit: Duration) -> Result<PausedMachine, MachineError> {
        let waited = self.vcpus.time_since_begun_pause();
        let limit = limit.min(self.parts.pause_timeout(waited.unwrap_or_default()));
        let started = Instant::now();
        let on_delay = || {
            // A slow vCPU may be waiting for memory that has been lost.
            self.parts.report_halt();
            if started.elapsed() >= limit {
                self.parts.give_up_missing_memory();
            }
        };
        let limit_with_release = limit.saturating_add(RELEASE_TIMEOUT);
        let paused = self
            .vcpus
            .pause_with_delay_callback(limit_with_release, on_delay);
        let vcpus = match paused {
            Ok(vcpus) => vcpus,
            Err(error) => {
                self.parts.rescue_disks(REST_DEADLINE);
                return Err(error.into());
            }
        };
        self.parts.report_halt();
        self.parts.paused_at = Some(PauseStart::now());
        self.parts.io_devices.begin_pause(Instant::now());
        Ok(PausedMachine {
            vcpus,
            parts: self.parts,
        })
    }

    /// Begins a pause if a vCPU may be waiting for a memory server, and returns whether
    /// [`Self::pause`] would wait for it. Stopped vCPUs do not continue by themselves.
    ///
    /// Without such a server, this method does nothing. After the time limit of the server, the
    /// pause counts as complete, so that [`Self::pause`] returns the error.
    pub(crate) fn begin_pause(&mut self) -> PauseProgress {
        let Some(limit) = self.parts.server_timeout() else {
            return PauseProgress::Complete;
        };
        let progress = self.vcpus.begin_pause();
        if self.vcpus.time_since_begun_pause() >= Some(limit) {
            return PauseProgress::Complete;
        }
        progress
    }

    /// Returns whether a pause was begun, and not completed yet.
    pub(crate) fn has_begun_pause(&self) -> bool {
        self.vcpus.time_since_begun_pause().is_some()
    }

    /// Attaches a client to the console.
    pub(crate) fn attach_console(&self, client: ConsoleClient) -> Result<(), AttachError> {
        self.parts.attach_console(client)
    }

    /// Returns whether the guest kernel has panicked since the boot.
    pub(crate) fn has_panicked(&self) -> bool {
        self.parts.board.has_panicked()
    }

    /// Returns the receiver of machine events.
    #[must_use]
    pub fn events(&self) -> &MachineEvents {
        &self.parts.events
    }

    /// Returns the machine without its vCPUs.
    pub(crate) fn parts(&self) -> &Parts {
        &self.parts
    }

    /// Returns the machine without its vCPUs, for changes.
    pub(crate) fn parts_mut(&mut self) -> &mut Parts {
        &mut self.parts
    }

    /// Returns the activity of each vCPU.
    pub(crate) fn vcpu_activity(&self) -> Vec<VcpuActivity> {
        self.vcpus.activity()
    }

    /// Returns the guest memory.
    pub(crate) fn memory(&self) -> &GuestMemory {
        self.parts.board.memory()
    }
}
