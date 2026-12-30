//! The VM of the KVM backend.

use std::os::fd::BorrowedFd;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use kiln_event::Event;
use kiln_hypervisor::{
    DeviceMemoryController, Doorbell, DoorbellAddress, DoorbellController, DoorbellValue, Gsi,
    HostDeviceController, HypervisorError, InterruptController, InterruptLineController,
    InterruptMessage, InterruptRoute, PluggableMemoryController, ReadOnlyMemoryController, Vcpu,
    Vm, WrittenPageRecorder,
};
use kiln_memory::{AttachedFile, DeviceMemory, GuestMemory, RamRange, WrittenRange};
use kiln_units::GuestAddress;
use kvm_bindings::{
    KVM_IRQ_ROUTING_IRQCHIP, KVM_IRQ_ROUTING_MSI, KvmIrqRouting, kvm_irq_routing_entry,
    kvm_irq_routing_irqchip, kvm_irq_routing_msi, kvm_irq_routing_msi__bindgen_ty_1, kvm_msi,
};
use kvm_ioctls::{DeviceFd, IoEventAddress, NoDatamatch, VmFd};

use super::architecture::{MESSAGE_ROUTE_FLAGS, PIN_ROUTES, VmDetails};
use super::borrowed_event::BorrowedEvent;
use super::memory_slots::{MemorySlots, SlotAccess};
use super::vcpu::KvmVcpu;
use super::{host_devices, refused};

/// A KVM VM.
#[derive(Debug)]
pub(super) struct KvmVm {
    /// The part that is shared with the vCPUs.
    pub(super) machine: Arc<Machine>,
}

/// The VM file descriptor and the guest memory. In KVM, a VM exists as long as one of its vCPUs
/// exists, so each vCPU also owns a reference to this structure.
#[derive(Debug)]
pub(super) struct Machine {
    /// The file descriptor of the VM. Fields are dropped in order, so it is closed before the
    /// memory is released.
    pub(super) file: VmFd,
    /// The memory slots.
    slots: Mutex<MemorySlots>,
    /// The KVM device that knows the host devices of the VM, if there are any.
    host_devices: OnceLock<DeviceFd>,
    /// The part that depends on the architecture.
    pub(super) details: VmDetails,
}

impl KvmVm {
    /// Wraps a new VM.
    pub(super) fn new(file: VmFd, details: VmDetails) -> Self {
        Self {
            machine: Arc::new(Machine {
                file,
                slots: Mutex::default(),
                host_devices: OnceLock::new(),
                details,
            }),
        }
    }
}

impl Machine {
    /// Returns the size of the memory that KVM shares with each vCPU, in bytes.
    pub(super) fn shared_size(&self) -> usize {
        self.file.run_size()
    }

    /// Locks the memory slots. The data is consistent even after a panic of another thread, because
    /// each slot is added or removed in one step.
    fn slots(&self) -> MutexGuard<'_, MemorySlots> {
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds all usable ranges of `memory` to the guest.
    fn add(&self, memory: &GuestMemory, access: SlotAccess) -> Result<(), HypervisorError> {
        let mut slots = self.slots();
        memory
            .usable_ranges()
            .try_for_each(|range| slots.add(&self.file, memory, range, access))
    }
}

impl Vm for KvmVm {
    fn add_memory(&self, memory: &GuestMemory) -> Result<(), HypervisorError> {
        self.machine.add(memory, SlotAccess::ReadWrite)
    }

    fn add_attached_files(&self, files: &[AttachedFile]) -> Result<(), HypervisorError> {
        let mut slots = self.machine.slots();
        let mut files = files.iter();
        files.try_for_each(|file| slots.add_file(&self.machine.file, file))
    }

    fn remove_attached_file(&self, file: &AttachedFile) -> Result<(), HypervisorError> {
        let start = file.range().start;
        self.machine.slots().remove(&self.machine.file, start)
    }

    fn doorbells(self: Arc<Self>) -> Option<Arc<dyn DoorbellController>> {
        Some(self)
    }

    fn written_page_recorder(&self) -> Option<&dyn WrittenPageRecorder> {
        Some(self)
    }

    /// Has no effect, because no copy exists on this system.
    fn prepare_memory_copy(&self) -> Result<(), HypervisorError> {
        Ok(())
    }

    fn host_device_controller(&self) -> Option<&dyn HostDeviceController> {
        Some(self)
    }

    fn create_vcpu(&self, index: u32) -> Result<Box<dyn Vcpu>, HypervisorError> {
        let file = self
            .machine
            .file
            .create_vcpu(index.into())
            .map_err(refused("create a vCPU"))?;
        Ok(Box::new(KvmVcpu::new(file, Arc::clone(&self.machine))?))
    }
}

impl WrittenPageRecorder for KvmVm {
    fn track_written_pages(&self) -> Result<(), HypervisorError> {
        self.machine.slots().track_written_pages(&self.machine.file)
    }

    fn stop_tracking_written_pages(&self) -> Result<(), HypervisorError> {
        let mut slots = self.machine.slots();
        slots.stop_tracking_written_pages(&self.machine.file)
    }

    fn take_written_pages(&self) -> Result<Vec<WrittenRange>, HypervisorError> {
        self.machine.slots().take_written_pages(&self.machine.file)
    }
}

impl HostDeviceController for KvmVm {
    fn use_host_device(&self, file: BorrowedFd<'_>) -> Result<(), HypervisorError> {
        host_devices::register(&self.machine.file, &self.machine.host_devices, file)
    }

    fn release_host_device(&self, file: BorrowedFd<'_>) -> Result<(), HypervisorError> {
        host_devices::forget(&self.machine.host_devices, file)
    }
}

impl DeviceMemoryController for KvmVm {
    fn add_device_memory(
        &self,
        start: GuestAddress,
        memory: &Arc<DeviceMemory>,
    ) -> Result<(), HypervisorError> {
        let mut slots = self.machine.slots();
        slots.add_device(&self.machine.file, start, memory)
    }

    fn remove_device_memory(&self, start: GuestAddress) -> Result<(), HypervisorError> {
        self.machine.slots().remove(&self.machine.file, start)
    }
}

impl PluggableMemoryController for KvmVm {
    fn plug_memory(&self, memory: &GuestMemory, range: RamRange) -> Result<(), HypervisorError> {
        let Machine { file, .. } = &*self.machine;
        let mut slots = self.machine.slots();
        slots.add(file, memory, range, SlotAccess::ReadWrite)
    }

    fn unplug_memory(&self, range: RamRange) -> Result<(), HypervisorError> {
        self.machine.slots().remove(&self.machine.file, range.start)
    }
}

impl ReadOnlyMemoryController for KvmVm {
    fn add_read_only_memory(&self, memory: &GuestMemory) -> Result<(), HypervisorError> {
        self.machine.add(memory, SlotAccess::ReadOnly)
    }

    fn remove_read_only_memory(&self, memory: &GuestMemory) -> Result<(), HypervisorError> {
        let mut slots = self.machine.slots();
        memory
            .boot_ranges()
            .try_for_each(|range| slots.remove(&self.machine.file, range.start))
    }
}

impl DoorbellController for KvmVm {
    fn add_doorbell(&self, doorbell: Doorbell, event: &Event) -> Result<(), HypervisorError> {
        let address = io_event_address(doorbell.address);
        let event = &BorrowedEvent::from(event);
        let vm = &self.machine.file;
        match doorbell.value {
            DoorbellValue::Any => vm.register_ioevent(event, &address, NoDatamatch),
            DoorbellValue::U16(value) => vm.register_ioevent(event, &address, value),
            DoorbellValue::U32(value) => vm.register_ioevent(event, &address, value),
        }
        .map_err(refused("add a doorbell"))
    }

    fn remove_doorbell(&self, doorbell: Doorbell, event: &Event) -> Result<(), HypervisorError> {
        let address = io_event_address(doorbell.address);
        let event = &BorrowedEvent::from(event);
        let vm = &self.machine.file;
        match doorbell.value {
            DoorbellValue::Any => vm.unregister_ioevent(event, &address, NoDatamatch),
            DoorbellValue::U16(value) => vm.unregister_ioevent(event, &address, value),
            DoorbellValue::U32(value) => vm.unregister_ioevent(event, &address, value),
        }
        .map_err(refused("remove a doorbell"))
    }
}

impl InterruptController for KvmVm {
    fn raise_interrupt(&self, message: InterruptMessage) {
        let [a0, a1, a2, a3, a4, a5, a6, a7] = message.address.to_le_bytes();
        // KVM reports an error if no vCPU can receive the message. The guest is the cause, so there
        // is nothing to report.
        let _ = self.machine.file.signal_msi(kvm_msi {
            address_lo: u32::from_le_bytes([a0, a1, a2, a3]),
            address_hi: u32::from_le_bytes([a4, a5, a6, a7]),
            data: message.data,
            flags: MESSAGE_ROUTE_FLAGS,
            devid: message.device_id,
            ..Default::default()
        });
    }

    fn raise_pin(&self, pin: u32) {
        super::architecture::raise_pin(&self.machine.file, pin);
    }

    fn lines(&self) -> Option<&dyn InterruptLineController> {
        Some(self)
    }
}

impl InterruptLineController for KvmVm {
    fn connect_interrupt(&self, gsi: Gsi, event: &Event) -> Result<(), HypervisorError> {
        self.machine
            .file
            .register_irqfd(&BorrowedEvent::from(event), gsi.0)
            .map_err(refused("connect an interrupt"))
    }

    fn disconnect_interrupt(&self, gsi: Gsi, event: &Event) -> Result<(), HypervisorError> {
        self.machine
            .file
            .unregister_irqfd(&BorrowedEvent::from(event), gsi.0)
            .map_err(refused("disconnect an interrupt"))
    }

    fn set_interrupt_routes(&self, routes: &[InterruptRoute]) -> Result<(), HypervisorError> {
        // The new routes replace all existing ones, including those of the pins.
        let pins = (0..PIN_ROUTES).map(pin_entry);
        let entries: Vec<_> = pins.chain(routes.iter().map(message_entry)).collect();
        let table = KvmIrqRouting::from_entries(&entries).map_err(|_| {
            HypervisorError::TooManyInterruptRoutes {
                count: routes.len(),
            }
        })?;
        self.machine
            .file
            .set_gsi_routing(&table)
            .map_err(refused("set interrupt routes"))
    }
}

/// Converts the address of a doorbell to the type of `kvm-ioctls`.
fn io_event_address(address: DoorbellAddress) -> IoEventAddress {
    match address {
        DoorbellAddress::Memory(address) => IoEventAddress::Mmio(address.as_u64()),
        DoorbellAddress::Port(port) => IoEventAddress::Pio(port.into()),
    }
}

/// Returns the route from an interrupt line to the pin with the same number.
fn pin_entry(line: u32) -> kvm_irq_routing_entry {
    let mut entry = kvm_irq_routing_entry {
        gsi: line,
        type_: KVM_IRQ_ROUTING_IRQCHIP,
        ..Default::default()
    };
    entry.u.irqchip = kvm_irq_routing_irqchip {
        irqchip: 0,
        pin: line,
    };
    entry
}

/// Converts an interrupt route to the structure of KVM.
fn message_entry(route: &InterruptRoute) -> kvm_irq_routing_entry {
    let [a0, a1, a2, a3, a4, a5, a6, a7] = route.message.address.to_le_bytes();
    let mut entry = kvm_irq_routing_entry {
        gsi: route.gsi.0,
        type_: KVM_IRQ_ROUTING_MSI,
        flags: MESSAGE_ROUTE_FLAGS,
        ..Default::default()
    };
    entry.u.msi = kvm_irq_routing_msi {
        address_lo: u32::from_le_bytes([a0, a1, a2, a3]),
        address_hi: u32::from_le_bytes([a4, a5, a6, a7]),
        data: route.message.data,
        __bindgen_anon_1: kvm_irq_routing_msi__bindgen_ty_1 {
            devid: route.message.device_id,
        },
    };
    entry
}
