//! The exits from the guest.
//!
//! The guest can cause each of them at any time and with any operands. An exit that Kiln cannot
//! handle therefore causes an exception in the guest, as on KVM, and never ends the VM.

use kiln_hypervisor::{DeviceAccess, HypervisorError, VcpuStop};
use kiln_units::GuestAddress;

use crate::exception::{Context, Exception};
use crate::framework::{Exit, GuestAccess};
use crate::psci::{self, Call, Outcome};
use crate::registers::{
    EXCEPTION_LINK, EXCEPTION_SYNDROME, EXCEPTION_VECTORS, FAULT_ADDRESS, PROCESSOR_STATE,
    PROGRAM_COUNTER, Register, SAVED_PROCESSOR_STATE, SYSTEM_CONTROL,
};
use crate::syndrome::{CallInstruction, Cause, DataAbort, DataAccess, SystemRegisterAccess};
use crate::vcpu::FrameworkVcpu;
use crate::vcpu_states::Power;

/// The size of an instruction in bytes.
const INSTRUCTION_SIZE: u64 = 4;

/// The bits of the processor state that apply only to the current instruction: `PSTATE.SS`, with
/// which a debugger in the guest executes a single one, and `PSTATE.BTYPE`, the kind of the last
/// branch.
const STATE_OF_INSTRUCTION: u64 = 1 << 21 | 0b11 << 10;

/// `OSLAR_EL1`: a debugger locks its registers.
const DEBUG_LOCK: u16 = 0x8084;
/// `OSLSR_EL1`: the state of this lock.
const DEBUG_LOCK_STATE: u16 = 0x808c;
/// `OSDLR_EL1`: a second lock for the same purpose.
const DEBUG_DOUBLE_LOCK: u16 = 0x809c;

/// The value of [`DEBUG_LOCK_STATE`]: the lock exists, and is open.
const OPEN_LOCK: u64 = 1 << 3;

/// The next action after an exit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Next {
    /// Enter the guest again.
    Continue,
    /// Wait until the vCPU can run.
    Wait,
    /// End the run.
    Stop(VcpuStop),
}

/// An access that failed although the guest has memory at the address.
///
/// Another vCPU can add memory between the failed access and the exit. The access then succeeds
/// when the guest repeats it. If it fails again without a change of the memory, the host cannot
/// provide the memory, for example because its file has become shorter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct MissedAccess {
    /// The guest address.
    address: u64,
    /// The generation of the mappings at the time of the exit.
    generation: u64,
}

impl FrameworkVcpu {
    /// Handles an exit.
    pub(crate) fn handle(
        &mut self,
        exit: Exit,
        devices: &dyn DeviceAccess,
    ) -> Result<Next, HypervisorError> {
        let (cause, virtual_address, address) = match exit {
            // `FrameworkVcpu::run` handles the request to stop. Without an interrupt controller, no
            // interrupt can report the timer.
            Exit::Stopped | Exit::Timer => return Ok(Next::Continue),
            Exit::Other(reason) => {
                let reason = format!("exit reason {reason}");
                return Err(HypervisorError::UnexpectedStop { reason });
            }
            Exit::Exception {
                syndrome,
                virtual_address,
                physical_address,
            } => (Cause::of(syndrome), virtual_address, physical_address),
        };
        if let Cause::InstructionAbort { .. } | Cause::DataAbort(_) = cause {
            self.machine.map_missing(GuestAddress::new(address))?;
        }
        match cause {
            Cause::Wait => self.skip_instruction()?,
            Cause::FirmwareCall {
                instruction,
                immediate,
            } => return self.call_firmware(instruction, immediate),
            Cause::SystemRegister(access) => self.access_system_register(access)?,
            Cause::InstructionAbort { is_page_table_walk } => {
                let is_repeated = is_page_table_walk && self.record_write(address)?;
                if !is_repeated && !self.has_missed_memory(address, false)? {
                    self.cause_exception(Exception::InstructionAbort(virtual_address))?;
                }
            }
            Cause::DataAbort(DataAbort {
                is_write,
                is_page_table_walk,
                access,
            }) => {
                let is_repeated = (is_write || is_page_table_walk) && self.record_write(address)?;
                if !is_repeated && !self.has_missed_memory(address, is_write)? {
                    let address = GuestAddress::new(address);
                    self.access_device(access, address, virtual_address, devices)?;
                }
            }
            Cause::Other => self.cause_exception(Exception::UndefinedInstruction)?,
        }
        Ok(Next::Continue)
    }

    /// Records a write to a page that the guest cannot write because its writes are recorded.
    /// Returns whether it can write the page now, and must therefore repeat the access.
    ///
    /// The processor also writes to the page tables of the guest, to mark an entry as used or
    /// changed. The syndrome of an instruction does not say so. As in KVM, each failed access to a
    /// page table therefore counts as a write. Apple M4 does not offer this feature to guests.
    fn record_write(&self, address: u64) -> Result<bool, HypervisorError> {
        self.machine.record_write(GuestAddress::new(address))
    }

    /// Returns whether the guest has memory at an address that permits the access, and must
    /// therefore repeat it.
    ///
    /// # Errors
    ///
    /// Fails if the guest has repeated the access already.
    fn has_missed_memory(&mut self, address: u64, is_write: bool) -> Result<bool, HypervisorError> {
        let mappings = self.machine.mappings();
        let is_permitted = match mappings.access_at(address) {
            Some(GuestAccess::ReadWrite) => true,
            Some(GuestAccess::ReadOnly) => !is_write,
            None => false,
        };
        let generation = mappings.generation();
        drop(mappings);
        if !is_permitted {
            return Ok(false);
        }
        let missed = Some(MissedAccess {
            address,
            generation,
        });
        if self.missed_access == missed {
            let address = GuestAddress::new(address);
            return Err(HypervisorError::MemoryFault { address });
        }
        self.missed_access = missed;
        Ok(true)
    }

    /// Performs an access to a device.
    fn access_device(
        &self,
        access: DataAccess,
        address: GuestAddress,
        virtual_address: u64,
        devices: &dyn DeviceAccess,
    ) -> Result<(), HypervisorError> {
        match access {
            DataAccess::Load(load) => {
                let mut data = [0xff; 8];
                if let Some(data) = data.get_mut(..load.size) {
                    devices.read_memory(address, data);
                }
                self.set_general(load.general, load.extend(data))?;
            }
            DataAccess::Store { general, size } => {
                let data = self.general(general)?.to_le_bytes();
                if let Some(data) = data.get(..size) {
                    devices.write_memory(address, data);
                }
            }
            DataAccess::CacheMaintenance => {}
            DataAccess::Undescribed => {
                return self.cause_exception(Exception::DataAbort(virtual_address));
            }
        }
        self.skip_instruction()
    }

    /// Performs an access to a system register that the framework does not implement. Linux opens
    /// the lock of the debug registers during its boot.
    fn access_system_register(&self, access: SystemRegisterAccess) -> Result<(), HypervisorError> {
        match (access.register, access.is_read) {
            (DEBUG_LOCK | DEBUG_DOUBLE_LOCK, false) => {}
            (DEBUG_DOUBLE_LOCK, true) => self.set_general(access.general, 0)?,
            (DEBUG_LOCK_STATE, true) => self.set_general(access.general, OPEN_LOCK)?,
            _ => return self.cause_exception(Exception::UndefinedInstruction),
        }
        self.skip_instruction()
    }

    /// Executes a call of the firmware.
    fn call_firmware(
        &self,
        instruction: CallInstruction,
        immediate: u16,
    ) -> Result<Next, HypervisorError> {
        if instruction == CallInstruction::SecureMonitor {
            self.skip_instruction()?;
        }
        // The calling convention defines only the constant 0.
        if immediate != 0 {
            self.set_general(0, u64::MAX)?;
            return Ok(Next::Continue);
        }
        let call = Call {
            function: self.general(0)?,
            arguments: [self.general(1)?, self.general(2)?, self.general(3)?],
        };
        Ok(match psci::execute(&call, &self.machine.vcpus) {
            Outcome::Return(value) => {
                self.set_general(0, value)?;
                Next::Continue
            }
            Outcome::StopVcpu => {
                self.machine.vcpus.set_power(self.index, Power::Off);
                Next::Wait
            }
            Outcome::End(stop) => Next::Stop(stop),
        })
    }

    /// Causes an exception in the guest, at the current instruction.
    fn cause_exception(&self, exception: Exception) -> Result<(), HypervisorError> {
        let context = Context {
            program_counter: self.value(PROGRAM_COUNTER)?,
            processor_state: self.value(PROCESSOR_STATE)?,
            system_control: self.value(SYSTEM_CONTROL)?,
            vectors: self.value(EXCEPTION_VECTORS)?,
        };
        let entry = exception.enter(&context);
        self.write(EXCEPTION_LINK, context.program_counter)?;
        self.write(SAVED_PROCESSOR_STATE, context.processor_state)?;
        self.write(EXCEPTION_SYNDROME, entry.syndrome)?;
        if let Some(address) = entry.fault_address {
            self.write(FAULT_ADDRESS, address)?;
        }
        self.write(PROCESSOR_STATE, entry.processor_state)?;
        self.write(PROGRAM_COUNTER, entry.program_counter)
    }

    /// Continues with the next instruction, as if the processor had completed the current one.
    fn skip_instruction(&self) -> Result<(), HypervisorError> {
        let state = self.value(PROCESSOR_STATE)?;
        if state & STATE_OF_INSTRUCTION != 0 {
            self.write(PROCESSOR_STATE, state & !STATE_OF_INSTRUCTION)?;
        }
        let current = self.value(PROGRAM_COUNTER)?;
        self.write(PROGRAM_COUNTER, current.wrapping_add(INSTRUCTION_SIZE))
    }

    /// Reads a general register. Number 31 is always 0.
    fn general(&self, number: u32) -> Result<u64, HypervisorError> {
        if number < 31 {
            self.value(Register::Core(number))
        } else {
            Ok(0)
        }
    }

    /// Writes a general register. A value for number 31 is discarded.
    fn set_general(&self, number: u32, value: u64) -> Result<(), HypervisorError> {
        if number < 31 {
            self.write(Register::Core(number), value)
        } else {
            Ok(())
        }
    }

    /// Reads a register that every vCPU has.
    fn value(&self, register: Register) -> Result<u64, HypervisorError> {
        Ok(self.read(register)?.unwrap_or_default())
    }
}
