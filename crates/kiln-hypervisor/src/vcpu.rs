//! The trait for a vCPU, and the trait for its device accesses.

use std::fmt::Debug;

use kiln_debugger::Trap;
use kiln_units::GuestAddress;

use crate::{
    ClockReading, Debugging, HypervisorError, StatisticsSource, VcpuClock, VcpuRegisters, VcpuState,
};

/// A virtual processor. The thread that runs the vCPU owns it.
pub trait Vcpu: VcpuRegisters + Debug + Send {
    /// Prepares the current thread to run the vCPU, and returns the interrupter that can stop
    /// it. After this call, only this thread may run the vCPU. The call can wait until the vCPUs
    /// with lower indices have threads too.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor rejects the request.
    fn attach_to_thread(&mut self) -> Result<Box<dyn VcpuInterrupter>, HypervisorError>;

    /// Runs the guest until it is interrupted or resets. Device accesses are forwarded to
    /// `devices`, and the guest then continues.
    ///
    /// # Errors
    ///
    /// Fails if the guest cannot continue. A guest can cause this error intentionally, so the
    /// caller must end only the guest.
    fn run(&mut self, devices: &dyn DeviceAccess) -> Result<VcpuStop, HypervisorError>;

    /// Returns the complete state of the vCPU, except its clock.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor rejects the request.
    fn state(&self) -> Result<VcpuState, HypervisorError>;

    /// Restores a state of this vCPU, or of another vCPU with the same configuration. The clock is
    /// synchronised with the other vCPUs of the VM, and the timer is disabled.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor rejects a part of the state. The state of the vCPU is then
    /// undefined.
    fn set_state(&self, state: &VcpuState) -> Result<(), HypervisorError>;

    /// Withholds the vCPU from the guest, or makes it available again. A new vCPU is available. The
    /// vCPU must not run while it is withheld.
    ///
    /// On aarch64, KVM starts a powered-off vCPU at the request of the guest, without the VMM. The
    /// guest would then wait for a vCPU that never runs. A withheld vCPU therefore counts as
    /// powered on, so KVM returns an error to the guest. An available vCPU is powered off until the
    /// guest starts it, and [`Self::state`] also returns this state for a withheld one.
    ///
    /// On x86-64, a guest receives no response to the start of a vCPU. KVM keeps the interrupts for
    /// this purpose (INIT and SIPI) until the vCPU runs. A vCPU that becomes available discards
    /// them, and waits for a new start. Otherwise, it would execute code at an address that the
    /// guest has since used for something else.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor rejects the request.
    fn set_availability(&mut self, availability: VcpuAvailability) -> Result<(), HypervisorError>;

    /// Returns the clock of the vCPU at the instant `at`.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor rejects the request.
    fn clock(&self, at: &ClockReading) -> Result<VcpuClock, HypervisorError>;

    /// Sets the clock of the vCPU, so that it had the value `clock` at the instant `at`. The caller
    /// must restore the state first, because the state determines whether the timer is enabled.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor rejects the request.
    fn set_clock(&self, clock: &VcpuClock, at: &ClockReading) -> Result<(), HypervisorError>;

    /// Applies the settings of a debugger, or removes them. They remain in effect until the next
    /// call, except the exception, which is delivered once, even if the next call precedes the next
    /// run. The caller must first restore the registers.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor rejects the request.
    fn set_debugging(&self, debugging: Option<&Debugging>) -> Result<(), HypervisorError>;

    /// Returns the source of the statistics of this vCPU, or `None` if the hypervisor has none.
    /// Only a vCPU that is not running can return it.
    fn statistics(&self) -> Option<Box<dyn StatisticsSource>>;

    /// Informs the guest that the vCPU was paused, if the guest uses the paravirtual clock. The
    /// watchdogs of the guest then ignore the pause.
    fn report_pause(&self);
}

/// Interrupts one vCPU. Any thread of the process can use it.
///
/// A drop can cancel an interruption that has not arrived yet, so the interrupter must exist until
/// the vCPU has stopped.
pub trait VcpuInterrupter: Debug + Send + Sync {
    /// Stops the vCPU, possibly shortly after this function returns. If the thread of the vCPU is
    /// not in the guest at that time, the next run stops immediately.
    ///
    /// # Errors
    ///
    /// Fails if the host rejects the request.
    fn interrupt(&self) -> Result<(), HypervisorError>;
}

/// Whether the guest can use a vCPU.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum VcpuAvailability {
    /// The guest can start and use the vCPU.
    #[default]
    Available,
    /// The guest cannot start the vCPU, which does not run.
    Withheld,
}

/// The reason for the stop of a vCPU.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VcpuStop {
    /// Another thread interrupted the vCPU. Spurious interruptions are possible.
    Interrupted,
    /// The guest requested a reset through its firmware interface (PSCI on aarch64). An x86-64
    /// guest uses a device for this purpose.
    Reset,
    /// The guest crashed with a triple fault, which exists only on x86-64.
    TripleFault,
    /// The guest requested a power-off through its firmware interface (PSCI on aarch64). An x86-64
    /// guest uses a device for this purpose.
    PowerOff,
    /// The vCPU has reached a trap for the debugger. This occurs only after a call of
    /// [`Vcpu::set_debugging`].
    Trap(Trap),
}

/// The device accesses of vCPUs. Several vCPUs can call these functions concurrently. The guest
/// controls all addresses, lengths and values.
///
/// If no device handles a read, `data` must remain unchanged. It initially contains only one-bits,
/// like the response of a PC.
pub trait DeviceAccess {
    /// Reads from an I/O port.
    fn read_port(&self, port: u16, data: &mut [u8]);

    /// Writes to an I/O port.
    fn write_port(&self, port: u16, data: &[u8]);

    /// Reads from an address that is not RAM.
    fn read_memory(&self, address: GuestAddress, data: &mut [u8]);

    /// Writes to an address that is not RAM.
    fn write_memory(&self, address: GuestAddress, data: &[u8]);

    /// Reports that the guest has finished handling a level-triggered interrupt.
    fn end_interrupt(&self, vector: u8);

    /// Reports that the kernel of the guest has crashed. The guest may continue, for example to
    /// save a dump. Only guests with the Hyper-V interface report a crash in this way.
    fn report_crash(&self) {}
}
