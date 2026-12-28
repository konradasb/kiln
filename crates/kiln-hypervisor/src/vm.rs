//! The trait for a virtual machine.

use std::os::fd::BorrowedFd;

use kiln_memory::{AttachedFile, GuestMemory, WrittenRange};

use crate::{
    DeviceMemoryController, DoorbellController, HypervisorError, InterruptController,
    PluggableMemoryController, ReadOnlyMemoryController, Vcpu, VmArchitecture,
};

/// A virtual machine, which consists of memory, vCPUs and interrupts.
pub trait Vm:
    DeviceMemoryController
    + DoorbellController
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
    /// [`Self::remove_attached_file`] or its end. [`Self::take_written_pages`] does not report
    /// writes to them. A write to a read-only file is forwarded to a device. On aarch64, this is
    /// limited to instructions that store one general-purpose register. All others cause an
    /// external abort in the guest.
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

    /// Starts recording the pages of RAM that the guest writes.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor rejects the request.
    fn track_written_pages(&self) -> Result<(), HypervisorError>;

    /// Stops the recording, and discards the recorded pages.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor rejects the request.
    fn stop_tracking_written_pages(&self) -> Result<(), HypervisorError>;

    /// Returns the pages that the guest has written since the previous call, and clears the record.
    /// The result can include pages that the guest has only read, because KVM records a page when
    /// it becomes writable for the guest.
    ///
    /// The result does not include writes by Kiln, which [`GuestMemory::take_written_pages`]
    /// returns.
    ///
    /// # Errors
    ///
    /// Fails if the recording is not active.
    fn take_written_pages(&self) -> Result<Vec<WrittenRange>, HypervisorError>;

    /// Tells the hypervisor that the VM uses a device of the host, by the VFIO file of its group or
    /// of the device itself. The hypervisor then respects the caching attributes of the guest if
    /// the device can bypass the caches of the processors.
    ///
    /// # Errors
    ///
    /// Fails if the host kernel does not support VFIO in KVM, or if the file is not one of VFIO.
    fn use_host_device(&self, file: BorrowedFd<'_>) -> Result<(), HypervisorError>;

    /// Ends the use of a device after [`use_host_device`](Self::use_host_device), and closes its
    /// file.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not use the device.
    fn release_host_device(&self, file: BorrowedFd<'_>) -> Result<(), HypervisorError>;

    /// Creates the vCPU with this index. On x86-64, the index is also the APIC ID.
    ///
    /// # Errors
    ///
    /// Fails if a vCPU with this index already exists, or if the hypervisor rejects the request.
    fn create_vcpu(&self, index: u32) -> Result<Box<dyn Vcpu>, HypervisorError>;
}
