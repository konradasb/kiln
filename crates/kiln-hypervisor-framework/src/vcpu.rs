//! The vCPU of the backend.
//!
//! The framework creates a vCPU in the thread that runs it, and only after the interrupt
//! controller. A new [`FrameworkVcpu`] therefore only collects the values of its registers, and
//! [`Vcpu::attach_to_thread`] creates the vCPU of the framework with them.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use kiln_hypervisor::{
    ClockReading, Debugging, DeviceAccess, FloatingPointRegister, HypervisorError, RegisterId,
    StatisticsSource, Vcpu, VcpuAvailability, VcpuClock, VcpuInterrupter, VcpuRegisters, VcpuStart,
    VcpuState, VcpuStop, host_counter,
};

use crate::exits::{MissedAccess, Next};
use crate::framework::{self, ThreadVcpu, VectorRegister, refused};
use crate::registers::{
    FLOATING_POINT_CONTROL, FLOATING_POINT_STATUS, InitialValue, PROGRAM_COUNTER, Register,
};
use crate::vcpu_states::{Power, Start, StateInterrupter, StopRequest, Wait};
use crate::vm::Machine;

/// A vCPU.
#[derive(Debug)]
pub(crate) struct FrameworkVcpu {
    /// The vCPU of the framework, once a thread has created it. Fields are dropped in order, so it
    /// is destroyed before the VM.
    vcpu: Option<ThreadVcpu>,
    /// The VM, which must exist while the vCPU can run.
    pub(crate) machine: Arc<Machine>,
    /// The index in the VM.
    pub(crate) index: u32,
    /// The requests of other threads to stop the vCPU.
    stop_request: Arc<StopRequest>,
    /// The registers that were set before the creation in the thread.
    prepared: RefCell<PreparedRegisters>,
    /// The last access that failed although the address has memory.
    pub(crate) missed_access: Option<MissedAccess>,
}

/// Registers that differ from their values after a reset.
#[derive(Debug, Default)]
struct PreparedRegisters {
    /// The core and system registers.
    registers: BTreeMap<Register, u64>,
    /// The vector registers.
    vectors: BTreeMap<VectorRegister, u128>,
}

/// Returns the value of a register that is constant for all vCPUs, or `None` for all others.
pub(crate) fn constant_value(register: Register) -> Result<Option<u64>, HypervisorError> {
    match register.initial_value(0) {
        Some(value @ (InitialValue::Constant(_) | InitialValue::Feature { .. })) => {
            resolve(value).map(Some)
        }
        Some(InitialValue::Reset(_)) | None => Ok(None),
    }
}

/// Returns the number of an initial value.
fn resolve(value: InitialValue) -> Result<u64, HypervisorError> {
    match value {
        InitialValue::Reset(value) | InitialValue::Constant(value) => Ok(value),
        InitialValue::Feature { number, hidden } => {
            Ok(framework::feature_register(number)? & !hidden)
        }
    }
}

impl FrameworkVcpu {
    /// Adds a vCPU to the VM.
    ///
    /// # Errors
    ///
    /// Fails if the VM has a vCPU with this index.
    pub(crate) fn new(index: u32, machine: Arc<Machine>) -> Result<Self, HypervisorError> {
        let stop_request = machine.vcpus.add(index)?;
        Ok(Self {
            stop_request,
            vcpu: None,
            machine,
            index,
            prepared: RefCell::default(),
            missed_access: None,
        })
    }

    /// Returns the initial value of a register, or `None` if the vCPU does not have it.
    fn initial_value(&self, register: Register) -> Result<Option<InitialValue>, HypervisorError> {
        let value = register.initial_value(self.index);
        // The features are resolved here, so that only `Reset` denotes a register that can change.
        Ok(match value {
            Some(value @ InitialValue::Feature { .. }) => {
                Some(InitialValue::Constant(resolve(value)?))
            }
            other => other,
        })
    }

    /// Reads a register.
    pub(crate) fn read(&self, register: Register) -> Result<Option<u64>, HypervisorError> {
        let initial = match self.initial_value(register)? {
            Some(InitialValue::Reset(value)) => value,
            Some(InitialValue::Constant(value)) => return Ok(Some(value)),
            _ => return Ok(None),
        };
        let Some(vcpu) = &self.vcpu else {
            let prepared = self.prepared.borrow();
            let value = prepared.registers.get(&register);
            return Ok(Some(value.copied().unwrap_or(initial)));
        };
        match register {
            Register::Core(number) => vcpu.core_register(number),
            Register::System(number) => vcpu.system_register(number),
            Register::Interrupt(number) => vcpu.interrupt_register(number),
        }
        .map(Some)
    }

    /// Writes a register that the guest can change.
    pub(crate) fn write(&self, register: Register, value: u64) -> Result<(), HypervisorError> {
        let Some(vcpu) = &self.vcpu else {
            let mut prepared = self.prepared.borrow_mut();
            prepared.registers.insert(register, value);
            return Ok(());
        };
        write_to(vcpu, register, value)
    }

    /// Creates the vCPU of the framework in this thread, unless this has happened already. Waits
    /// for the threads of the vCPUs with lower indices.
    fn attach(&mut self) -> Result<(), HypervisorError> {
        if let Some(vcpu) = &self.vcpu {
            if vcpu.belongs_to_current_thread() {
                return Ok(());
            }
            return Err(refused("run a vCPU", "it belongs to another thread"));
        }
        self.machine.vcpus.wait_for_lower(self.index)?;
        let vcpu = ThreadVcpu::create()?;
        for register in Register::all_constant() {
            self.write_constant(&vcpu, register)?;
        }
        self.write_all(&vcpu, &self.prepared.take())?;
        self.machine.vcpus.set_handle(self.index, vcpu.handle());
        self.vcpu = Some(vcpu);
        Ok(())
    }

    /// Writes a constant register, if the framework has another default. Older processors lack some
    /// of the registers.
    fn write_constant(&self, vcpu: &ThreadVcpu, register: Register) -> Result<(), HypervisorError> {
        let (Register::System(number), Some(InitialValue::Constant(value))) =
            (register, self.initial_value(register)?)
        else {
            return Ok(());
        };
        match vcpu.system_register(number) {
            Ok(default) if default != value => vcpu.set_system_register(number, value),
            _ => Ok(()),
        }
    }

    /// Resets all registers.
    fn reset(&self) -> Result<(), HypervisorError> {
        let none = PreparedRegisters::default();
        let Some(vcpu) = &self.vcpu else {
            self.prepared.replace(none);
            return Ok(());
        };
        self.write_all(vcpu, &none)
    }

    /// Returns the registers that the guest can change. Those of the interrupt controller exist
    /// once it has started.
    pub(crate) fn writable_registers(&self) -> impl Iterator<Item = Register> + use<> {
        let has_interrupts = self.machine.has_interrupt_controller();
        Register::all_writable()
            .filter(move |register| has_interrupts || !matches!(register, Register::Interrupt(_)))
    }

    /// Writes all registers that the guest can change: those in `prepared`, and the others with
    /// their values after a reset.
    fn write_all(
        &self,
        vcpu: &ThreadVcpu,
        prepared: &PreparedRegisters,
    ) -> Result<(), HypervisorError> {
        for register in self.writable_registers() {
            let set = prepared.registers.get(&register);
            let value = match (set, register.initial_value(0)) {
                (Some(value), _) => *value,
                (None, Some(InitialValue::Reset(value))) => value,
                (None, _) => continue,
            };
            match write_to(vcpu, register, value) {
                // The processor does not have the register, so the guest cannot change it.
                Err(_) if register.is_optional() && set.is_none() => {}
                written => written?,
            }
        }
        for register in (0..32).filter_map(VectorRegister::new) {
            let value = prepared.vectors.get(&register);
            vcpu.set_vector(register, value.copied().unwrap_or(0))?;
        }
        Ok(())
    }

    /// Starts the vCPU at the request of another one.
    pub(crate) fn begin(&self, start: Start) -> Result<(), HypervisorError> {
        self.reset()?;
        self.write(PROGRAM_COUNTER, start.entry)?;
        self.write(Register::Core(0), start.argument)
    }

    /// Runs the vCPU until the next exit, and handles it.
    fn enter(&mut self, devices: &dyn DeviceAccess) -> Result<Next, HypervisorError> {
        let Some(vcpu) = &mut self.vcpu else {
            return Err(refused("run a vCPU", "it does not belong to a thread"));
        };
        let exit = vcpu.run()?;
        self.handle(exit, devices)
    }

    /// Returns the vector register or the core register that contains a floating-point register.
    fn place(register: FloatingPointRegister) -> Result<Register, Option<VectorRegister>> {
        match register {
            FloatingPointRegister::Vector(index) => Err(VectorRegister::new(index)),
            FloatingPointRegister::Status => Ok(FLOATING_POINT_STATUS),
            FloatingPointRegister::Control => Ok(FLOATING_POINT_CONTROL),
        }
    }
}

/// Writes a register of the framework.
fn write_to(vcpu: &ThreadVcpu, register: Register, value: u64) -> Result<(), HypervisorError> {
    match register {
        Register::Core(number) => vcpu.set_core_register(number, value),
        Register::System(number) => vcpu.set_system_register(number, value),
        Register::Interrupt(number) => vcpu.set_interrupt_register(number, value),
    }
}

/// Returns the error for a register that the vCPU does not have, or for an invalid value.
fn unusable(action: &'static str, id: RegisterId) -> HypervisorError {
    HypervisorError::Register { action, id }
}

/// Returns the error for a vector register that does not exist.
fn no_vector() -> HypervisorError {
    refused("access a vector register", "it does not exist")
}

impl Drop for FrameworkVcpu {
    fn drop(&mut self) {
        self.machine.vcpus.remove(self.index);
    }
}

impl VcpuRegisters for FrameworkVcpu {
    fn initialise(&self, start: VcpuStart) -> Result<(), HypervisorError> {
        self.reset()?;
        let power = match start {
            VcpuStart::Running => Power::On,
            VcpuStart::PoweredOff => Power::Off,
        };
        self.machine.vcpus.set_power(self.index, power);
        Ok(())
    }

    fn register(&self, id: RegisterId) -> Result<u64, HypervisorError> {
        let register = Register::of(id).ok_or(unusable("read", id))?;
        self.read(register)?.ok_or(unusable("read", id))
    }

    fn set_register(&self, id: RegisterId, value: u64) -> Result<(), HypervisorError> {
        let register = Register::of(id).ok_or(unusable("write", id))?;
        match self.initial_value(register)? {
            Some(InitialValue::Reset(_)) => self.write(register, value),
            Some(InitialValue::Constant(constant)) if constant == value => Ok(()),
            _ => Err(unusable("write", id)),
        }
    }

    fn floating_point_register(
        &self,
        register: FloatingPointRegister,
    ) -> Result<u128, HypervisorError> {
        let vector = match Self::place(register) {
            Ok(register) => return Ok(self.read(register)?.unwrap_or(0).into()),
            Err(vector) => vector.ok_or_else(no_vector)?,
        };
        let Some(vcpu) = &self.vcpu else {
            let prepared = self.prepared.borrow();
            return Ok(prepared.vectors.get(&vector).copied().unwrap_or(0));
        };
        vcpu.vector(vector)
    }

    fn set_floating_point_register(
        &self,
        register: FloatingPointRegister,
        value: u128,
    ) -> Result<(), HypervisorError> {
        let vector = match Self::place(register) {
            // Both registers have 32 bits.
            Ok(register) => {
                let value = u64::try_from(value & u128::from(u32::MAX));
                return self.write(register, value.unwrap_or_default());
            }
            Err(vector) => vector.ok_or_else(no_vector)?,
        };
        let Some(vcpu) = &self.vcpu else {
            self.prepared.borrow_mut().vectors.insert(vector, value);
            return Ok(());
        };
        vcpu.set_vector(vector, value)
    }
}

impl Vcpu for FrameworkVcpu {
    fn attach_to_thread(&mut self) -> Result<Box<dyn VcpuInterrupter>, HypervisorError> {
        self.attach()?;
        let states = Arc::clone(&self.machine.vcpus);
        Ok(Box::new(StateInterrupter::new(states, self.index)))
    }

    fn run(&mut self, devices: &dyn DeviceAccess) -> Result<VcpuStop, HypervisorError> {
        self.attach()?;
        if let Some(vcpu) = &self.vcpu {
            vcpu.set_counter_offset(self.machine.counter_offset())?;
        }
        let mut next = Next::Wait;
        loop {
            match next {
                Next::Continue if self.stop_request.take() => return Ok(VcpuStop::Interrupted),
                Next::Continue => {}
                Next::Wait => match self.machine.vcpus.wait(self.index) {
                    Wait::Continue => {}
                    Wait::Start(start) => self.begin(start)?,
                    Wait::Stopped => return Ok(VcpuStop::Interrupted),
                },
                Next::Stop(stop) => return Ok(stop),
            }
            next = self.enter(devices)?;
        }
    }

    fn state(&self) -> Result<VcpuState, HypervisorError> {
        self.read_state()
    }

    fn set_state(&self, state: &VcpuState) -> Result<(), HypervisorError> {
        self.write_state(state)
    }

    fn set_availability(&mut self, availability: VcpuAvailability) -> Result<(), HypervisorError> {
        let power = match availability {
            VcpuAvailability::Withheld => Power::Withheld,
            VcpuAvailability::Available => Power::Off,
        };
        self.machine.vcpus.set_power(self.index, power);
        Ok(())
    }

    fn clock(&self, at: &ClockReading) -> Result<VcpuClock, HypervisorError> {
        let counter = host_counter().wrapping_sub(self.machine.counter_offset());
        Ok(VcpuClock {
            virtual_counter: counter.wrapping_sub(ticks_since(at)),
            // The framework has no offset for this counter.
            physical_counter: None,
        })
    }

    fn set_clock(&self, clock: &VcpuClock, at: &ClockReading) -> Result<(), HypervisorError> {
        let counter = clock.virtual_counter.wrapping_add(ticks_since(at));
        let offset = host_counter().wrapping_sub(counter);
        let shared = &self.machine.counter_offset;
        shared.store(offset, Ordering::Relaxed);
        Ok(())
    }

    fn set_debugging(&self, debugging: Option<&Debugging>) -> Result<(), HypervisorError> {
        if debugging.is_some() {
            let capability = "a debugger for the guest";
            return Err(HypervisorError::MissingCapability { capability });
        }
        Ok(())
    }

    fn statistics(&self) -> Option<Box<dyn StatisticsSource>> {
        None
    }

    /// Has no effect, because the guest has no paravirtual clock.
    fn report_pause(&self) {}
}

/// Returns the ticks of the counter since an earlier instant.
fn ticks_since(at: &ClockReading) -> u64 {
    host_counter().wrapping_sub(at.host_counter)
}
