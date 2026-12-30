//! A vCPU of the framework, which belongs to the thread that created it.
//!
//! The framework rejects requests of other threads. The only function for them is the one that
//! stops the vCPU. A thread can have one vCPU at most, and destroys it at its end at the latest.

use std::cell::RefCell;
use std::mem;
use std::ptr;
use std::thread::{self, ThreadId};

use kiln_hypervisor::HypervisorError;

use super::functions::{Functions, VcpuExit, Vector, functions};
use super::{check, refused};

thread_local! {
    /// The vCPU of this thread. The end of the thread destroys it, even if its [`ThreadVcpu`] has
    /// moved to another thread.
    static OWN_VCPU: RefCell<Option<Existence>> = const { RefCell::new(None) };
}

/// The existence of a vCPU, which ends with a drop in the thread of the vCPU.
#[derive(Debug)]
struct Existence {
    /// The functions of the framework.
    functions: &'static Functions,
    /// The ID of the vCPU.
    id: u64,
}

impl Drop for Existence {
    fn drop(&mut self) {
        // SAFETY: the value never leaves the thread of the vCPU. The pointer to the reason for the
        // exit is not used afterwards: `ThreadVcpu::run` is only possible in this thread, and only
        // before this drop.
        unsafe { (self.functions.hv_vcpu_destroy)(self.id) };
    }
}

/// The reason for an exit from the guest.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Exit {
    /// Another thread has stopped the vCPU.
    Stopped,
    /// The guest has caused an exception that the hypervisor must handle.
    Exception {
        /// The cause, in the format of `ESR_EL2`.
        syndrome: u64,
        /// The virtual address of a failed access.
        virtual_address: u64,
        /// The guest physical address of a failed access.
        physical_address: u64,
    },
    /// The virtual timer has expired in a VM without an interrupt controller.
    Timer,
    /// Any other reason (`hv_exit_reason_t`).
    Other(u32),
}

/// A vector register, V0 to V31.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct VectorRegister(u8);

impl VectorRegister {
    /// Returns the register with this index, or `None` if it does not exist.
    pub(crate) fn new(index: u8) -> Option<Self> {
        (index < 32).then_some(Self(index))
    }
}

/// Stops a vCPU. Any thread can use it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct VcpuHandle {
    /// The functions of the framework.
    functions: &'static Functions,
    /// The ID of the vCPU.
    id: u64,
}

impl VcpuHandle {
    /// Stops the vCPU. If it is not running, its next run stops immediately.
    pub(crate) fn stop(self) -> Result<(), HypervisorError> {
        let mut id = self.id;
        // SAFETY: the function reads one ID. It rejects the ID of a vCPU that does not exist.
        let result = unsafe { (self.functions.hv_vcpus_exit)(&raw mut id, 1) };
        check("interrupt a vCPU", result)
    }
}

/// A vCPU, for its thread.
#[derive(Debug)]
pub(crate) struct ThreadVcpu {
    /// The functions of the framework.
    functions: &'static Functions,
    /// The ID of the vCPU.
    id: u64,
    /// The reason for the last exit, which the framework writes.
    exit: *const VcpuExit,
    /// The thread that has created the vCPU.
    owner: ThreadId,
}

// SAFETY: only the pointer prevents the automatic implementation. `run` is the only function that
// dereferences it, after a check that it runs in the thread that owns the vCPU.
unsafe impl Send for ThreadVcpu {}

impl ThreadVcpu {
    /// Creates a vCPU for the current thread, with registers whose values are undefined.
    ///
    /// # Errors
    ///
    /// Fails if the thread has a vCPU already, or if the VM has the maximum number of vCPUs.
    pub(crate) fn create() -> Result<Self, HypervisorError> {
        let functions = functions()?;
        let (mut id, mut exit) = (0, ptr::null());
        // SAFETY: the function writes the ID and the pointer. A null pointer requests the default
        // configuration.
        let result =
            unsafe { (functions.hv_vcpu_create)(&raw mut id, &raw mut exit, ptr::null_mut()) };
        check("create a vCPU", result)?;
        OWN_VCPU.set(Some(Existence { functions, id }));
        Ok(Self {
            functions,
            id,
            exit,
            owner: thread::current().id(),
        })
    }

    /// Returns the part that other threads can use.
    pub(crate) fn handle(&self) -> VcpuHandle {
        VcpuHandle {
            functions: self.functions,
            id: self.id,
        }
    }

    /// Returns whether the vCPU belongs to the current thread.
    pub(crate) fn belongs_to_current_thread(&self) -> bool {
        thread::current().id() == self.owner
    }

    /// Returns the ID, if the vCPU belongs to the current thread. The ID can have a new owner after
    /// the end of the thread, so other threads must not use it.
    fn owned_id(&self, action: &'static str) -> Result<u64, HypervisorError> {
        if self.belongs_to_current_thread() {
            Ok(self.id)
        } else {
            Err(refused(action, "the vCPU belongs to another thread"))
        }
    }

    /// Runs the guest until the next exit.
    pub(crate) fn run(&mut self) -> Result<Exit, HypervisorError> {
        let id = self.owned_id("run a vCPU")?;
        // SAFETY: the guest accesses only memory that was mapped with `VirtualMachine::map`, whose
        // caller guarantees that this is sound.
        let result = unsafe { (self.functions.hv_vcpu_run)(id) };
        check("run a vCPU", result)?;
        // SAFETY: the pointer is from the creation of the vCPU, which still exists: only the drop
        // of `self` or the end of this thread destroys it. The framework writes the structure only
        // while `hv_vcpu_run` runs, for which this thread is the only caller.
        let exit = unsafe { *self.exit };
        Ok(match exit.reason {
            0 => Exit::Stopped,
            1 => Exit::Exception {
                syndrome: exit.syndrome,
                virtual_address: exit.virtual_address,
                physical_address: exit.physical_address,
            },
            2 => Exit::Timer,
            other => Exit::Other(other),
        })
    }

    /// Reads a core register. `number` is a value of the C type `hv_reg_t`.
    pub(crate) fn core_register(&self, number: u32) -> Result<u64, HypervisorError> {
        let action = "read a register";
        let id = self.owned_id(action)?;
        let mut value = 0;
        // SAFETY: the function writes one value, and rejects unknown registers.
        let result = unsafe { (self.functions.hv_vcpu_get_reg)(id, number, &raw mut value) };
        check(action, result)?;
        Ok(value)
    }

    /// Writes a core register. `number` is a value of the C type `hv_reg_t`.
    pub(crate) fn set_core_register(&self, number: u32, value: u64) -> Result<(), HypervisorError> {
        let action = "write a register";
        let id = self.owned_id(action)?;
        // SAFETY: the function affects only the vCPU, and rejects unknown registers.
        let result = unsafe { (self.functions.hv_vcpu_set_reg)(id, number, value) };
        check(action, result)
    }

    /// Reads a system register. `number` is a value of the C type `hv_sys_reg_t`.
    pub(crate) fn system_register(&self, number: u16) -> Result<u64, HypervisorError> {
        let action = "read a system register";
        let id = self.owned_id(action)?;
        let mut value = 0;
        // SAFETY: the function writes one value, and rejects unknown registers.
        let result = unsafe { (self.functions.hv_vcpu_get_sys_reg)(id, number, &raw mut value) };
        check(action, result)?;
        Ok(value)
    }

    /// Writes a system register. `number` is a value of the C type `hv_sys_reg_t`.
    pub(crate) fn set_system_register(
        &self,
        number: u16,
        value: u64,
    ) -> Result<(), HypervisorError> {
        let action = "write a system register";
        let id = self.owned_id(action)?;
        // SAFETY: the function affects only the vCPU, and rejects unknown registers.
        let result = unsafe { (self.functions.hv_vcpu_set_sys_reg)(id, number, value) };
        check(action, result)
    }

    /// Reads a register of the interrupt controller for this vCPU. `number` is a value of the C
    /// type `hv_gic_icc_reg_t`.
    pub(crate) fn interrupt_register(&self, number: u16) -> Result<u64, HypervisorError> {
        let action = "read an interrupt register";
        let id = self.owned_id(action)?;
        let mut value = 0;
        // SAFETY: the function writes one value, and rejects unknown registers.
        let result = unsafe { (self.functions.hv_gic_get_icc_reg)(id, number, &raw mut value) };
        check(action, result)?;
        Ok(value)
    }

    /// Writes a register of the interrupt controller for this vCPU. `number` is a value of the C
    /// type `hv_gic_icc_reg_t`.
    pub(crate) fn set_interrupt_register(
        &self,
        number: u16,
        value: u64,
    ) -> Result<(), HypervisorError> {
        let action = "write an interrupt register";
        let id = self.owned_id(action)?;
        // SAFETY: the function affects only the vCPU, and rejects unknown registers.
        let result = unsafe { (self.functions.hv_gic_set_icc_reg)(id, number, value) };
        check(action, result)
    }

    /// Reads a vector register.
    pub(crate) fn vector(&self, register: VectorRegister) -> Result<u128, HypervisorError> {
        let action = "read a vector register";
        let id = self.owned_id(action)?;
        let mut value = 0_u128;
        let target = (&raw mut value).cast::<Vector>();
        // SAFETY: the function writes 16 bytes. `u128` has this size, a sufficient alignment and no
        // invalid values.
        let result =
            unsafe { (self.functions.hv_vcpu_get_simd_fp_reg)(id, register.0.into(), target) };
        check(action, result)?;
        Ok(value)
    }

    /// Writes a vector register.
    pub(crate) fn set_vector(
        &self,
        register: VectorRegister,
        value: u128,
    ) -> Result<(), HypervisorError> {
        let action = "write a vector register";
        let id = self.owned_id(action)?;
        // SAFETY: both types have 16 bytes, and all values are valid for both.
        let value = unsafe { mem::transmute::<u128, Vector>(value) };
        // SAFETY: the function affects only the vCPU.
        let result =
            unsafe { (self.functions.hv_vcpu_set_simd_fp_reg)(id, register.0.into(), value) };
        check(action, result)
    }

    /// Sets the difference between the counter of the host, which `kiln_hypervisor::host_counter`
    /// returns, and the virtual counter of the guest.
    pub(crate) fn set_counter_offset(&self, offset: u64) -> Result<(), HypervisorError> {
        let action = "set the counter of a vCPU";
        let id = self.owned_id(action)?;
        // SAFETY: the function affects only the vCPU.
        let result = unsafe { (self.functions.hv_vcpu_set_vtimer_offset)(id, offset) };
        check(action, result)
    }
}

impl Drop for ThreadVcpu {
    fn drop(&mut self) {
        // The framework rejects this request in other threads. The end of the thread then destroys
        // the vCPU.
        if self.belongs_to_current_thread() {
            // An error means that the thread is ending, and has destroyed the vCPU already.
            let _ = OWN_VCPU.try_with(RefCell::take);
        }
    }
}
