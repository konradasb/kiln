//! The VM of the backend.

use std::mem;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use kiln_hypervisor::{
    ClockReading, DeviceMemoryController, DoorbellController, GicAddresses, HostDeviceController,
    HypervisorError, InterruptController, InterruptControllerState, InterruptLineController,
    InterruptMessage, PluggableMemoryController, ReadOnlyMemoryController,
    SavableInterruptController, Vcpu, Vm, VmArchitecture, WritableFeatures, WrittenPageRecorder,
    host_counter,
};
use kiln_memory::{AttachedFile, DeviceMemory, GuestMemory, RamRange, WrittenRange};
use kiln_units::{GuestAddress, HexBytes};

use crate::framework::{GuestAccess, VirtualMachine, refused};
use crate::guest_mappings::GuestMappings;
use crate::interrupt_controller::{
    ENABLED_PINS, message_interrupt, message_interrupts, pin_interrupt,
};
use crate::vcpu::FrameworkVcpu;
use crate::vcpu_states::VcpuStates;

/// The maximum size of a saved interrupt controller in bytes. The framework of macOS 26 uses about
/// 126 kB, regardless of the number of vCPUs. The limit keeps a hostile snapshot from occupying the
/// parser of the framework.
const MAX_STATE_SIZE: usize = 1 << 20;

/// A VM of the framework.
#[derive(Debug)]
pub(crate) struct FrameworkVm {
    /// The part that is shared with the vCPUs.
    machine: Arc<Machine>,
}

/// The part of a VM that its vCPUs also use. The VM exists as long as one of them.
#[derive(Debug)]
pub(crate) struct Machine {
    /// The VM of the framework.
    vm: VirtualMachine,
    /// The memory of the guest.
    mappings: RwLock<GuestMappings>,
    /// The states of the vCPUs.
    pub(crate) vcpus: Arc<VcpuStates>,
    /// The addresses of the interrupt controller, once it has started.
    interrupt_controller: OnceLock<GicAddresses>,
    /// The counter of the host minus the counter of the guest, which is the same for all vCPUs.
    pub(crate) counter_offset: AtomicU64,
}

impl Machine {
    /// Returns the memory of the guest. The data is consistent even after a panic of another
    /// thread, because each change is one step.
    pub(crate) fn mappings(&self) -> RwLockReadGuard<'_, GuestMappings> {
        self.mappings.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns the memory of the guest for a change.
    fn mappings_mut(&self) -> RwLockWriteGuard<'_, GuestMappings> {
        let mappings = self.mappings.write();
        mappings.unwrap_or_else(PoisonError::into_inner)
    }

    /// Records a write of the guest, if this requires a change of its access to the page. Returns
    /// whether the access has changed.
    pub(crate) fn record_write(&self, address: GuestAddress) -> Result<bool, HypervisorError> {
        // Most failed writes are accesses to devices, which run at the same time.
        if !self.mappings().needs_record(address) {
            return Ok(false);
        }
        self.mappings_mut().record_write(&self.vm, address)
    }

    /// Maps memory that the guest lacks at this address after a failed preparation of a copy.
    /// Otherwise, this function has no effect.
    ///
    /// # Errors
    ///
    /// Fails if the framework refuses the memory again. The guest cannot continue then.
    pub(crate) fn map_missing(&self, address: GuestAddress) -> Result<(), HypervisorError> {
        if !self.mappings().is_missing(address) {
            return Ok(());
        }
        self.mappings_mut().map_missing(&self.vm)
    }

    /// Adds all usable ranges of `memory` to the guest.
    fn add(&self, memory: &GuestMemory, access: GuestAccess) -> Result<(), HypervisorError> {
        let mut mappings = self.mappings_mut();
        memory
            .usable_ranges()
            .try_for_each(|range| mappings.add(&self.vm, memory, range, access))
    }

    /// Removes the range that starts at this address.
    fn remove(&self, start: GuestAddress) -> Result<(), HypervisorError> {
        self.mappings_mut().remove(&self.vm, start)
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        // This fails only if a vCPU still exists, because its thread has not ended. The guest could
        // then still access the memory, so the memory must stay mapped.
        if self.vm.destroy().is_err() {
            mem::forget(mem::take(&mut *self.mappings_mut()));
        }
    }
}

impl FrameworkVm {
    /// Creates a VM.
    pub(crate) fn create(address_bits: u32) -> Result<Self, HypervisorError> {
        Ok(Self {
            machine: Arc::new(Machine {
                vm: VirtualMachine::create(address_bits)?,
                mappings: RwLock::default(),
                vcpus: Arc::default(),
                interrupt_controller: OnceLock::new(),
                counter_offset: AtomicU64::new(0),
            }),
        })
    }
}

impl Vm for FrameworkVm {
    fn add_memory(&self, memory: &GuestMemory) -> Result<(), HypervisorError> {
        self.machine.add(memory, GuestAccess::ReadWrite)
    }

    fn add_attached_files(&self, files: &[AttachedFile]) -> Result<(), HypervisorError> {
        let mut mappings = self.machine.mappings_mut();
        let mut files = files.iter();
        files.try_for_each(|file| mappings.add_file(&self.machine.vm, file))
    }

    fn remove_attached_file(&self, file: &AttachedFile) -> Result<(), HypervisorError> {
        self.machine.remove(file.range().start)
    }

    fn doorbells(self: Arc<Self>) -> Option<Arc<dyn DoorbellController>> {
        None
    }

    fn written_page_recorder(&self) -> Option<&dyn WrittenPageRecorder> {
        Some(self)
    }

    fn prepare_memory_copy(&self) -> Result<(), HypervisorError> {
        self.machine.mappings_mut().map_again(&self.machine.vm)
    }

    fn host_device_controller(&self) -> Option<&dyn HostDeviceController> {
        None
    }

    fn create_vcpu(&self, index: u32) -> Result<Box<dyn Vcpu>, HypervisorError> {
        let vcpu = FrameworkVcpu::new(index, Arc::clone(&self.machine))?;
        Ok(Box::new(vcpu))
    }
}

impl WrittenPageRecorder for FrameworkVm {
    fn track_written_pages(&self) -> Result<(), HypervisorError> {
        let mut mappings = self.machine.mappings_mut();
        mappings.track_written_pages(&self.machine.vm)
    }

    fn stop_tracking_written_pages(&self) -> Result<(), HypervisorError> {
        let mut mappings = self.machine.mappings_mut();
        mappings.stop_tracking_written_pages(&self.machine.vm)
    }

    fn take_written_pages(&self) -> Result<Vec<WrittenRange>, HypervisorError> {
        let mut mappings = self.machine.mappings_mut();
        mappings.take_written_pages(&self.machine.vm)
    }
}

impl DeviceMemoryController for FrameworkVm {
    fn add_device_memory(
        &self,
        start: GuestAddress,
        memory: &Arc<DeviceMemory>,
    ) -> Result<(), HypervisorError> {
        let mut mappings = self.machine.mappings_mut();
        mappings.add_device(&self.machine.vm, start, memory)
    }

    fn remove_device_memory(&self, start: GuestAddress) -> Result<(), HypervisorError> {
        self.machine.remove(start)
    }
}

impl PluggableMemoryController for FrameworkVm {
    fn plug_memory(&self, memory: &GuestMemory, range: RamRange) -> Result<(), HypervisorError> {
        let mut mappings = self.machine.mappings_mut();
        mappings.add(&self.machine.vm, memory, range, GuestAccess::ReadWrite)
    }

    fn unplug_memory(&self, range: RamRange) -> Result<(), HypervisorError> {
        self.machine.remove(range.start)
    }
}

impl ReadOnlyMemoryController for FrameworkVm {
    fn add_read_only_memory(&self, memory: &GuestMemory) -> Result<(), HypervisorError> {
        self.machine.add(memory, GuestAccess::ReadOnly)
    }

    fn remove_read_only_memory(&self, memory: &GuestMemory) -> Result<(), HypervisorError> {
        let mut ranges = memory.boot_ranges();
        ranges.try_for_each(|range| self.machine.remove(range.start))
    }
}

impl InterruptController for FrameworkVm {
    fn raise_interrupt(&self, message: InterruptMessage) {
        let Some(addresses) = self.machine.interrupt_controller.get() else {
            return;
        };
        if let Some((address, interrupt)) = message_interrupt(addresses.message_controller, message)
        {
            // The framework refuses only an address or an interrupt outside of its frame.
            let _ = self.machine.vm.send_message(address, interrupt);
        }
    }

    fn raise_pin(&self, pin: u32) {
        let Some(interrupt) = pin_interrupt(pin) else {
            return;
        };
        for is_high in [true, false] {
            // The framework refuses this only without an interrupt controller, when no guest runs.
            let _ = self.machine.vm.set_level(interrupt, is_high);
        }
    }

    fn lines(&self) -> Option<&dyn InterruptLineController> {
        None
    }
}

impl SavableInterruptController for FrameworkVm {
    fn save_interrupt_controller(&self) -> Result<InterruptControllerState, HypervisorError> {
        let state = self.machine.vm.interrupt_controller_state()?;
        Ok(InterruptControllerState {
            opaque: Some(state.as_slice().into()),
            ..InterruptControllerState::default()
        })
    }

    fn restore_interrupt_controller(
        &self,
        state: &InterruptControllerState,
    ) -> Result<(), HypervisorError> {
        let state = state.opaque.as_ref().map(HexBytes::as_bytes);
        let state = state.filter(|state| state.len() <= MAX_STATE_SIZE);
        let state = state.ok_or(HypervisorError::InvalidState {
            part: "interrupt controller",
        })?;
        self.machine.vm.set_interrupt_controller_state(state)
    }
}

impl VmArchitecture for FrameworkVm {
    fn clock(&self) -> Result<ClockReading, HypervisorError> {
        let host_counter = host_counter();
        let wall = SystemTime::now().duration_since(UNIX_EPOCH);
        Ok(ClockReading {
            wall: wall.unwrap_or_default(),
            host_counter,
        })
    }

    fn start_interrupt_controller(&self, addresses: &GicAddresses) -> Result<(), HypervisorError> {
        let vm = &self.machine.vm;
        vm.create_interrupt_controller(addresses, message_interrupts())?;
        let started = self.machine.interrupt_controller.set(*addresses);
        started.map_err(|_| refused("start the interrupt controller", "it has started already"))
    }

    fn savable_interrupt_controller(&self) -> Option<&dyn SavableInterruptController> {
        Some(self)
    }

    fn is_interrupt_enabled(&self, pin: u32) -> Result<bool, HypervisorError> {
        let enabled = self.machine.vm.distributor_register(ENABLED_PINS)?;
        Ok(enabled.checked_shr(pin).unwrap_or(0) & 1 == 1)
    }

    fn reset_interrupt_controller(&self) -> Result<(), HypervisorError> {
        self.machine.vm.reset_interrupt_controller()
    }

    /// Has no effect, because the framework does not offer SVE.
    fn hide_scalable_vectors(&self) {}

    fn writable_features(&self) -> Result<WritableFeatures, HypervisorError> {
        Ok(WritableFeatures::none())
    }
}

impl Machine {
    /// Returns whether the interrupt controller has started.
    pub(crate) fn has_interrupt_controller(&self) -> bool {
        self.interrupt_controller.get().is_some()
    }

    /// Returns the counter of the host minus the counter of the guest.
    pub(crate) fn counter_offset(&self) -> u64 {
        self.counter_offset.load(Ordering::Relaxed)
    }
}
