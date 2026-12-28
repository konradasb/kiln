//! Access of a debugger to a paused machine.
//!
//! The debugger sees the machine as a [`Guest`]. Each vCPU thread reads and changes the registers
//! of its own vCPU, because only this thread may use the vCPU.

use std::collections::BTreeMap;

use kiln_debugger::{
    Architecture, Exception, Guest, GuestError, HardwareBreakpoint, HardwareSlots, Motion,
    Registers, VcpuRun,
};
use kiln_hypervisor::{Debugging, HypervisorError, Vcpu};
use kiln_memory::MemoryError;
use kiln_units::GuestAddress;

use super::architecture::{
    DEBUGGED_ARCHITECTURE, debugged_registers, hardware_slots, set_debugged_registers,
};
use super::{MachineError, PausedMachine};
use crate::vcpus::VcpuThreadError;

/// The guest of a debugger. The machine is missing while the guest runs, and every access then
/// fails. The debugger makes none.
#[derive(Debug)]
pub(crate) struct DebuggedGuest<'machine>(pub(crate) Option<&'machine mut PausedMachine>);

impl PausedMachine {
    /// Prepares the machine for a debugger: waits until its memory has the boot files, and checks
    /// that the host supports breakpoints.
    ///
    /// # Errors
    ///
    /// Fails if the boot files cannot be read, if the host cannot create or confine a thread, or if
    /// it does not support breakpoints.
    pub(crate) fn prepare_for_debugger(&mut self) -> Result<(), MachineError> {
        self.prepare_to_run()?;
        self.parts.loader.wait_until_confined()?;
        self.parts.loader.wait_until_idle()?;
        self.vcpus.wait_until_started()?;
        self.end_debugging(&BTreeMap::new())
    }

    /// Prepares the vCPUs for their next run under a debugger. The vCPUs that are not in `runs`
    /// stay stopped, even if the guest may use them.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses the breakpoints.
    pub(crate) fn debug(
        &mut self,
        runs: &[VcpuRun],
        hardware: &[HardwareBreakpoint],
    ) -> Result<(), MachineError> {
        self.parts.held_vcpus.clear();
        for index in 0..self.vcpus.count() {
            let run = runs.iter().find(|run| run.vcpu == index).copied();
            if run.is_none() && (self.parts.usable_vcpus())(index) {
                self.parts.held_vcpus.push(index);
            }
            let hardware = hardware.to_vec();
            // The guest can start to use another vCPU at any time.
            self.change_vcpu(index, move |vcpu| {
                vcpu.set_debugging(Some(&Debugging {
                    motion: run.map_or(Motion::Continue, |run| run.motion),
                    exception: run.and_then(|run| run.exception),
                    hardware: &hardware,
                }))
            })?;
        }
        Ok(())
    }

    /// Removes the settings of a debugger from all vCPUs, and returns these exceptions to the vCPUs
    /// that have caused them.
    ///
    /// # Errors
    ///
    /// Fails if the host does not support breakpoints.
    pub(crate) fn end_debugging(
        &mut self,
        exceptions: &BTreeMap<usize, Exception>,
    ) -> Result<(), MachineError> {
        self.parts.held_vcpus.clear();
        (0..self.vcpus.count()).try_for_each(|index| {
            let exception = exceptions.get(&index).copied();
            self.change_vcpu(index, move |vcpu| {
                if exception.is_some() {
                    // The exception stays pending when the next call removes the other settings.
                    vcpu.set_debugging(Some(&Debugging {
                        motion: Motion::Continue,
                        hardware: &[],
                        exception,
                    }))?;
                }
                vcpu.set_debugging(None)
            })
        })
    }

    /// Changes a vCPU in its thread.
    fn change_vcpu(
        &self,
        vcpu_index: usize,
        change: impl FnOnce(&dyn Vcpu) -> Result<(), HypervisorError> + Send + 'static,
    ) -> Result<(), MachineError> {
        let result = self.vcpus.visit(vcpu_index, change)?;
        Ok(result.map_err(|source| VcpuThreadError::Debug { vcpu_index, source })?)
    }
}

impl DebuggedGuest<'_> {
    /// Returns the machine.
    fn machine(&self) -> Result<&PausedMachine, GuestError> {
        self.0.as_deref().ok_or(GuestError::Refused)
    }

    /// Calls a function with a vCPU in its thread.
    fn visit<T: Send + 'static>(
        &self,
        vcpu: usize,
        visit: impl FnOnce(&dyn Vcpu) -> T + Send + 'static,
    ) -> Result<T, GuestError> {
        let result = self.machine()?.vcpus.visit(vcpu, visit);
        result.map_err(|_| GuestError::Refused)
    }
}

impl Guest for DebuggedGuest<'_> {
    fn architecture(&self) -> Architecture {
        DEBUGGED_ARCHITECTURE
    }

    fn vcpus(&self) -> Vec<usize> {
        self.machine().map_or_else(
            |_| Vec::new(),
            |machine| {
                let is_used = machine.parts.vcpus_of_guest();
                let vcpus = 0..machine.vcpus.count();
                vcpus.filter(|index| is_used(*index)).collect()
            },
        )
    }

    fn registers(&mut self, vcpu: usize) -> Result<Registers, GuestError> {
        let registers = self.visit(vcpu, debugged_registers)?;
        registers.map_err(|_| GuestError::Refused)
    }

    fn set_registers(&mut self, vcpu: usize, registers: &Registers) -> Result<(), GuestError> {
        let registers = registers.clone();
        let is_possible = self.visit(vcpu, move |vcpu| set_debugged_registers(vcpu, &registers))?;
        match is_possible {
            Ok(true) => Ok(()),
            Ok(false) => Err(GuestError::Invalid),
            Err(_) => Err(GuestError::Refused),
        }
    }

    fn read_memory(&self, address: GuestAddress, bytes: &mut [u8]) -> Result<(), GuestError> {
        let result = self.machine()?.memory().read_bytes(address, bytes);
        result.map_err(|error| memory_error(&error))
    }

    fn write_memory(&self, address: GuestAddress, bytes: &[u8]) -> Result<(), GuestError> {
        let result = self.machine()?.memory().write_instructions(address, bytes);
        result.map_err(|error| memory_error(&error))
    }

    fn hardware_slots(&mut self) -> HardwareSlots {
        let slots = self.visit(0, hardware_slots);
        slots.unwrap_or(HardwareSlots::Shared(0))
    }
}

/// Returns the error for an access that the memory refuses.
fn memory_error(error: &MemoryError) -> GuestError {
    match error {
        MemoryError::Lost { .. } => GuestError::Refused,
        _ => GuestError::NoMemory,
    }
}
