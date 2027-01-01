//! The trait for a virtual machine.

use std::sync::Arc;

use kiln_memory::{AttachedFile, GuestMemory};

use crate::{
    DeviceMemoryController, DoorbellController, HostDeviceController, HypervisorError,
    InterruptController, PluggableMemoryController, ReadOnlyMemoryController, Vcpu, VmArchitecture,
    WrittenPageRecorder,
};

/// A virtual machine, which consists of memory, vCPUs and interrupts.
///
/// Every hypervisor offers the supertraits. The methods that return an `Option` give access to the
/// parts that some hypervisors lack.
pub trait Vm:
    DeviceMemoryController
    + InterruptController
    + PluggableMemoryController
    + ReadOnlyMemoryController
    + VmArchitecture
{
    /// Adds all existing guest memory. Each plugged block is a separate range, which can be removed
    /// with [`PluggableMemoryController::unplug_memory`]. The memory remains mapped as long as the
    /// VM or one of its vCPUs exists.
    ///
    /// # Errors
    ///
    /// Fails if the memory overlaps existing memory, or if the number of ranges exceeds the limit
    /// of the hypervisor.
    fn add_memory(&self, memory: &GuestMemory) -> Result<(), HypervisorError>;

    /// Adds files that are attached to guest memory. The VM keeps them mapped until
    /// [`Self::remove_attached_file`] or its end. [`WrittenPageRecorder`] does not report writes to
    /// them. A write to a read-only file is forwarded to a device. On aarch64, this is limited to
    /// instructions that store one general-purpose register. All others cause an external abort in
    /// the guest.
    ///
    /// The files of a new VM should be added before the first vCPU is created, because later
    /// additions wait for a grace period of the kernel.
    ///
    /// # Errors
    ///
    /// Fails if an address is beyond the physical address space of the processor, or if the number
    /// of ranges exceeds the limit of the hypervisor.
    fn add_attached_files(&self, files: &[AttachedFile]) -> Result<(), HypervisorError>;

    /// Removes an attached file. No vCPU accesses its mapping after this call, and later accesses
    /// are forwarded to a device. This waits for a grace period of the kernel.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not have the file, or if the hypervisor rejects the request. The guest
    /// can then still access the file, which stays mapped.
    fn remove_attached_file(&self, file: &AttachedFile) -> Result<(), HypervisorError>;

    /// Returns the conversion of guest writes into events, if the hypervisor offers it. Without it,
    /// each such write stops the vCPU, and reaches the device through
    /// [`DeviceAccess`](crate::DeviceAccess).
    fn doorbells(self: Arc<Self>) -> Option<Arc<dyn DoorbellController>>;

    /// Returns the record of the pages that the guest writes, if the hypervisor offers one.
    fn written_page_recorder(&self) -> Option<&dyn WrittenPageRecorder>;

    /// Prepares the guest memory for a copy with [`GuestMemory::frozen_copy`]. The hypervisor can
    /// discard its page tables for this purpose, and fills them again when the guest accesses the
    /// memory. No vCPU may run.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor rejects the request. The guest can continue, because the hypervisor
    /// tries again at its next access to the memory. A second failure there stops the VM.
    fn prepare_memory_copy(&self) -> Result<(), HypervisorError>;

    /// Returns the use of host devices by the VM, if the hypervisor offers it.
    fn host_device_controller(&self) -> Option<&dyn HostDeviceController>;

    /// Creates the vCPU with this index. On x86-64, the index is also the APIC ID.
    ///
    /// # Errors
    ///
    /// Fails if a vCPU with this index already exists, or if the hypervisor rejects the request.
    fn create_vcpu(&self, index: u32) -> Result<Box<dyn Vcpu>, HypervisorError>;
}
