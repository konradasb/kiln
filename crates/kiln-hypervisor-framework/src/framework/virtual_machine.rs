//! The VM of this process. A process has one at most, so no function of the framework has an
//! argument for it.

use std::ffi::c_void;

use kiln_hypervisor::{GicAddresses, HypervisorError};
use kiln_units::{ByteSize, GuestAddress};

use super::functions::{Functions, OwnedObject, functions};
use super::{check, refused};

/// `HV_IPA_GRANULE_4KB`: the guest memory is mapped in units of 4 KiB.
const GRANULE_4_KIB: u32 = 0;

/// `HV_BUSY`: the process has the resource already.
const IN_USE: u32 = 0xfae9_4002;

/// The access of the guest to memory.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum GuestAccess {
    /// Reads, writes and execution.
    ReadWrite,
    /// Reads and execution. A write causes an exit.
    ReadOnly,
}

impl GuestAccess {
    /// Returns the C value (`hv_memory_flags_t`).
    fn flags(self) -> u64 {
        const READ: u64 = 1;
        const WRITE: u64 = 1 << 1;
        const EXECUTE: u64 = 1 << 2;

        match self {
            Self::ReadWrite => READ | WRITE | EXECUTE,
            Self::ReadOnly => READ | EXECUTE,
        }
    }
}

/// The VM of this process.
#[derive(Debug)]
pub(crate) struct VirtualMachine {
    /// The functions of the framework.
    functions: &'static Functions,
}

impl VirtualMachine {
    /// Creates the VM.
    ///
    /// # Errors
    ///
    /// Fails if the process has a VM already, or lacks the entitlement.
    pub(crate) fn create(address_bits: u32) -> Result<Self, HypervisorError> {
        let functions = functions()?;
        // SAFETY: the function creates a configuration.
        let configuration = unsafe { OwnedObject::new(functions.hv_vm_config_create) }?;
        let object = configuration.get();
        // SAFETY: the configuration exists.
        let result = unsafe { (functions.hv_vm_config_set_ipa_size)(object, address_bits) };
        check("set the size of guest addresses", result)?;
        // SAFETY: the configuration exists.
        let result = unsafe { (functions.hv_vm_config_set_ipa_granule)(object, GRANULE_4_KIB) };
        check("map guest memory in units of 4 KiB", result)?;
        // SAFETY: the configuration exists.
        let result = unsafe { (functions.hv_vm_create)(object) };
        if result.cast_unsigned() == IN_USE {
            return Err(refused(
                "create a VM",
                "macOS allows only one VM in a process",
            ));
        }
        check("create a VM", result)?;
        Ok(Self { functions })
    }

    /// Returns the same VM without the ability to map memory.
    #[cfg(test)]
    pub(crate) fn without_maps(&self) -> Self {
        /// Refuses each request, as if a resource is exhausted.
        unsafe extern "C" fn refuse(_: *mut c_void, _: u64, _: usize, _: u64) -> i32 {
            0xfae9_4005_u32.cast_signed()
        }

        let functions = Functions {
            hv_vm_map: refuse,
            ..*self.functions
        };
        Self {
            functions: Box::leak(Box::new(functions)),
        }
    }

    /// Destroys the VM. The guest cannot access any memory afterwards.
    ///
    /// # Errors
    ///
    /// Fails if a vCPU still exists.
    pub(crate) fn destroy(&self) -> Result<(), HypervisorError> {
        // SAFETY: the function has no requirements. Without a VM, all other functions return an
        // error.
        let result = unsafe { (self.functions.hv_vm_destroy)() };
        check("destroy the VM", result)
    }

    /// Maps host memory at a guest address.
    ///
    /// # Safety
    ///
    /// `host` must be the start of a mapping of `size` bytes in this process, to which no
    /// references exist. The mapping must exist until the guest range is unmapped or the VM is
    /// destroyed.
    pub(crate) unsafe fn map(
        &self,
        host: *const u8,
        guest: GuestAddress,
        size: ByteSize,
        access: GuestAccess,
    ) -> Result<(), HypervisorError> {
        let host = host.cast_mut().cast::<c_void>();
        // SAFETY: the caller guarantees the validity of the mapping. The framework rejects
        // addresses that are not aligned, and guest addresses beyond the address space.
        let result = unsafe {
            (self.functions.hv_vm_map)(host, guest.as_u64(), size.as_usize(), access.flags())
        };
        check("add memory", result)
    }

    /// Removes a range from the guest. No vCPU accesses it afterwards.
    pub(crate) fn unmap(&self, guest: GuestAddress, size: ByteSize) -> Result<(), HypervisorError> {
        // SAFETY: the function affects only the address space of the guest.
        let result = unsafe { (self.functions.hv_vm_unmap)(guest.as_u64(), size.as_usize()) };
        check("remove memory", result)
    }

    /// Changes the access of the guest to a range that is mapped. No vCPU has the previous access
    /// afterwards.
    pub(crate) fn protect(
        &self,
        guest: GuestAddress,
        size: ByteSize,
        access: GuestAccess,
    ) -> Result<(), HypervisorError> {
        // SAFETY: the function affects only the address space of the guest, whose memory Kiln never
        // accesses through references.
        let result = unsafe {
            (self.functions.hv_vm_protect)(guest.as_u64(), size.as_usize(), access.flags())
        };
        check("change the access to memory", result)
    }

    /// Creates the interrupt controller. `messages` are the first interrupt for messages, and their
    /// number.
    ///
    /// # Errors
    ///
    /// Fails if a vCPU exists in its thread already, or if the addresses are invalid.
    pub(crate) fn create_interrupt_controller(
        &self,
        addresses: &GicAddresses,
        messages: (u16, u16),
    ) -> Result<(), HypervisorError> {
        let functions = self.functions;
        // SAFETY: the function creates a configuration.
        let configuration = unsafe { OwnedObject::new(functions.hv_gic_config_create) }?;
        let object = configuration.get();
        let places = [
            (
                functions.hv_gic_config_set_distributor_base,
                addresses.distributor,
            ),
            (
                functions.hv_gic_config_set_redistributor_base,
                addresses.redistributors,
            ),
            (
                functions.hv_gic_config_set_msi_region_base,
                addresses.message_controller,
            ),
        ];
        for (set, address) in places {
            // SAFETY: the configuration exists.
            let result = unsafe { set(object, address.as_u64()) };
            check("place the interrupt controller", result)?;
        }
        let (first, count) = (messages.0.into(), messages.1.into());
        // SAFETY: the configuration exists.
        let result =
            unsafe { (functions.hv_gic_config_set_msi_interrupt_range)(object, first, count) };
        check("reserve interrupts for messages", result)?;
        // SAFETY: the configuration exists.
        let result = unsafe { (functions.hv_gic_create)(object) };
        check("create the interrupt controller", result)
    }

    /// Resets the interrupt controller.
    pub(crate) fn reset_interrupt_controller(&self) -> Result<(), HypervisorError> {
        // SAFETY: the function has no requirements.
        let result = unsafe { (self.functions.hv_gic_reset)() };
        check("reset the interrupt controller", result)
    }

    /// Returns the state of the interrupt controller, except the registers that belong to a vCPU.
    /// No vCPU may run.
    ///
    /// # Errors
    ///
    /// Fails if a vCPU runs, or if no interrupt controller exists.
    pub(crate) fn interrupt_controller_state(&self) -> Result<Vec<u8>, HypervisorError> {
        let functions = self.functions;
        let action = "save the interrupt controller";
        // SAFETY: the function creates a state.
        let state = unsafe { OwnedObject::new(functions.hv_gic_state_create) }
            .map_err(|_| refused(action, "it does not exist, or a vCPU is running"))?;
        let mut size = 0;
        // SAFETY: the state exists, and the function writes one size.
        let result = unsafe { (functions.hv_gic_state_get_size)(state.get(), &raw mut size) };
        check(action, result)?;
        let mut data = vec![0_u8; size];
        // SAFETY: the state exists. The function writes as many bytes as the previous one has
        // returned, which is the length of `data`.
        let result = unsafe {
            (functions.hv_gic_state_get_data)(state.get(), data.as_mut_ptr().cast::<c_void>())
        };
        check(action, result)?;
        Ok(data)
    }

    /// Sets the state of the interrupt controller. The framework validates `state`, which can be
    /// from an untrusted source.
    ///
    /// # Errors
    ///
    /// Fails if the framework rejects the state, or if a vCPU runs.
    pub(crate) fn set_interrupt_controller_state(
        &self,
        state: &[u8],
    ) -> Result<(), HypervisorError> {
        // SAFETY: the function reads `state.len()` bytes.
        let result = unsafe {
            (self.functions.hv_gic_set_state)(state.as_ptr().cast::<c_void>(), state.len())
        };
        check("restore the interrupt controller", result)
    }

    /// Raises an interrupt by a message to this address.
    pub(crate) fn send_message(
        &self,
        address: GuestAddress,
        interrupt: u32,
    ) -> Result<(), HypervisorError> {
        // SAFETY: the function has no requirements, and checks the address and the interrupt.
        let result = unsafe { (self.functions.hv_gic_send_msi)(address.as_u64(), interrupt) };
        check("raise an interrupt", result)
    }

    /// Sets the level of a shared interrupt.
    pub(crate) fn set_level(&self, interrupt: u32, is_high: bool) -> Result<(), HypervisorError> {
        // SAFETY: the function has no requirements, and checks the number of the interrupt.
        let result = unsafe { (self.functions.hv_gic_set_spi)(interrupt, is_high) };
        check("raise an interrupt", result)
    }

    /// Reads a register of the distributor, by its offset.
    pub(crate) fn distributor_register(&self, offset: u16) -> Result<u64, HypervisorError> {
        let mut value = 0;
        // SAFETY: the function writes one value, and checks the offset.
        let result = unsafe { (self.functions.hv_gic_get_distributor_reg)(offset, &raw mut value) };
        check("read a register of the interrupt controller", result)?;
        Ok(value)
    }
}
