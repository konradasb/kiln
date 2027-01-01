//! The vCPU of the KVM backend.

use std::io;
use std::slice;
use std::sync::Arc;

use kiln_hypervisor::{
    ClockReading, Debugging, DeviceAccess, HypervisorError, StatisticsSource, Vcpu,
    VcpuAvailability, VcpuClock, VcpuInterrupter, VcpuState, VcpuStop,
};
use kiln_units::GuestAddress;
#[cfg(target_arch = "aarch64")]
use kvm_bindings::KVM_EXIT_ARM_NISV;
use kvm_bindings::{
    KVM_SYSTEM_EVENT_CRASH, KVM_SYSTEM_EVENT_RESET, KVM_SYSTEM_EVENT_SHUTDOWN, kvm_run,
};
use kvm_ioctls::{VcpuExit, VcpuFd};

use super::architecture::{self, VcpuDetails};
use super::interruption::{self, TimerInterrupter};
use super::statistics::StatisticsFile;
use super::vm::Machine;

/// A KVM vCPU.
#[derive(Debug)]
pub(super) struct KvmVcpu {
    /// The file descriptor of the vCPU. Fields are dropped in order, so it is closed before
    /// `machine` is released.
    pub(super) file: VcpuFd,
    /// The VM and its memory, which must exist while the vCPU can run.
    pub(super) machine: Arc<Machine>,
    /// The part that depends on the architecture.
    pub(super) details: VcpuDetails,
}

/// An access to an I/O port. String instructions transfer several items.
struct PortAccess {
    /// The port number.
    port: u16,
    /// The direction, and the location of the data.
    data: PortData,
    /// The size of the data in bytes.
    length: usize,
}

/// The data of a port access, in the memory that KVM shares.
enum PortData {
    /// The guest reads. The device writes its response to this address.
    Read(*mut u8),
    /// The guest writes the data at this address.
    Write(*const u8),
}

/// The next action after an exit from the guest.
enum Next {
    /// Enter the guest again.
    Continue,
    /// Perform a port access, and enter the guest again.
    Port(PortAccess),
    /// Return from [`Vcpu::run`].
    Stop(VcpuStop),
    /// Report an internal error of KVM.
    InternalError,
}

impl KvmVcpu {
    /// Wraps a new vCPU of `machine`.
    pub(super) fn new(mut file: VcpuFd, machine: Arc<Machine>) -> Result<Self, HypervisorError> {
        exclude_from_forks(&mut file, machine.shared_size())?;
        Ok(Self {
            file,
            machine,
            details: VcpuDetails::default(),
        })
    }

    /// Enters the guest once, and handles the exit.
    fn enter(&mut self, devices: &dyn DeviceAccess) -> Result<Next, HypervisorError> {
        let exit = match self.file.run() {
            Ok(exit) => exit,
            Err(error) => return interrupted(error.into()),
        };
        match exit {
            VcpuExit::IoIn(port, data) => {
                return Ok(Next::Port(PortAccess {
                    port,
                    data: PortData::Read(data.as_mut_ptr()),
                    length: data.len(),
                }));
            }
            VcpuExit::IoOut(port, data) => {
                return Ok(Next::Port(PortAccess {
                    port,
                    data: PortData::Write(data.as_ptr()),
                    length: data.len(),
                }));
            }
            VcpuExit::MmioRead(address, data) => {
                data.fill(0xff);
                devices.read_memory(GuestAddress::new(address), data);
            }
            VcpuExit::MmioWrite(address, data) => {
                devices.write_memory(GuestAddress::new(address), data);
            }
            VcpuExit::IoapicEoi(vector) => devices.end_interrupt(vector),
            VcpuExit::Intr => return Ok(Next::Stop(VcpuStop::Interrupted)),
            VcpuExit::SystemEvent(KVM_SYSTEM_EVENT_SHUTDOWN, _) => {
                return Ok(Next::Stop(VcpuStop::PowerOff));
            }
            VcpuExit::SystemEvent(KVM_SYSTEM_EVENT_RESET, _) => {
                return Ok(Next::Stop(VcpuStop::Reset));
            }
            VcpuExit::SystemEvent(KVM_SYSTEM_EVENT_CRASH, _) => devices.report_crash(),
            // The guest has configured its synthetic interrupt controller, which KVM emulates. KVM
            // rejects the hypercalls that would require a response of the VMM, because the vCPU
            // does not declare them.
            VcpuExit::Hyperv => {}
            VcpuExit::Debug(exit) => {
                return Ok(Next::Stop(VcpuStop::Trap(architecture::trap(&exit))));
            }
            VcpuExit::Shutdown => return Ok(Next::Stop(VcpuStop::TripleFault)),
            VcpuExit::FailEntry(reason, processor) => {
                #[cfg(target_arch = "x86_64")]
                log::error!(
                    "the state of the vCPU that the processor refused: {}",
                    architecture::describe_refused_entry(&self.file)
                );
                return Err(HypervisorError::EntryRefused { reason, processor });
            }
            VcpuExit::InternalError => return Ok(Next::InternalError),
            #[cfg(target_arch = "aarch64")]
            VcpuExit::Unsupported(KVM_EXIT_ARM_NISV) => self.abort_access()?,
            VcpuExit::MemoryFault { gpa, .. } => {
                let address = GuestAddress::new(gpa);
                return Err(HypervisorError::MemoryFault { address });
            }
            other => {
                let reason = format!("{other:?}");
                return Err(HypervisorError::UnexpectedStop { reason });
            }
        }
        Ok(Next::Continue)
    }

    /// Performs a port access, one item at a time. For string instructions, `kvm-ioctls` returns
    /// the data of all items without the item size.
    #[expect(
        unsafe_code,
        reason = "the data of an exit is in memory shared with KVM"
    )]
    fn access_port(&mut self, access: &PortAccess, devices: &dyn DeviceAccess) {
        let run = self.file.get_kvm_run();
        // SAFETY: a `PortAccess` exists only after an exit for a port access, for which KVM
        // initialises the field `io` of the union.
        let width = usize::from(unsafe { run.__bindgen_anon_1.io.size }).max(1);
        // The pointer and the length are from a slice of `kvm-ioctls` in the memory that KVM shares
        // with this vCPU. This memory remains mapped while `self.file` exists. No other reference
        // to the data exists: the original slice has been dropped, and the data is in a different
        // page than `run`. KVM accesses the data only while the guest runs, which requires `self`.
        match access.data {
            PortData::Read(start) => {
                // SAFETY: see above. The original slice was mutable.
                let data = unsafe { slice::from_raw_parts_mut(start, access.length) };
                data.fill(0xff);
                for item in data.chunks_mut(width) {
                    devices.read_port(access.port, item);
                }
            }
            PortData::Write(start) => {
                // SAFETY: see above.
                let data = unsafe { slice::from_raw_parts(start, access.length) };
                for item in data.chunks(width) {
                    devices.write_port(access.port, item);
                }
            }
        }
    }

    /// Returns the error for an internal error of KVM.
    #[expect(unsafe_code, reason = "the exit information is a union")]
    fn internal_error(&mut self) -> HypervisorError {
        let run = self.file.get_kvm_run();
        // SAFETY: the last exit was an internal error, for which KVM initialises the field
        // `internal` of the union.
        let code = unsafe { run.__bindgen_anon_1.internal.suberror };
        HypervisorError::NotEmulated { code }
    }
}

/// Excludes the memory that KVM shares with a vCPU from forked processes. They cannot use this
/// memory, and their mapping would keep the VM alive.
#[expect(unsafe_code, reason = "`MADV_DONTFORK` has no safe interface")]
fn exclude_from_forks(file: &mut VcpuFd, size: usize) -> Result<(), HypervisorError> {
    let shared: *mut kvm_run = file.get_kvm_run();
    // SAFETY: `kvm-ioctls` has mapped `size` bytes at this address, and the call does not affect
    // the mapping of this process.
    let result = unsafe { libc::madvise(shared.cast(), size, libc::MADV_DONTFORK) };
    if result != 0 {
        return Err(HypervisorError::Refused {
            action: "exclude a vCPU from forked processes",
            source: io::Error::last_os_error(),
        });
    }
    Ok(())
}

/// Converts the error of `KVM_RUN`. An interruption by a signal is not an error.
fn interrupted(error: io::Error) -> Result<Next, HypervisorError> {
    match error.kind() {
        io::ErrorKind::Interrupted => {
            interruption::acknowledge();
            Ok(Next::Stop(VcpuStop::Interrupted))
        }
        // KVM returns this error if a vCPU that waits for its start by another vCPU wakes up
        // without a start.
        io::ErrorKind::WouldBlock => Ok(Next::Continue),
        _ if error.raw_os_error() == Some(libc::EFAULT) => {
            Err(HypervisorError::UnreadableMemory { source: error })
        }
        _ => Err(HypervisorError::Refused {
            action: "run a vCPU",
            source: error,
        }),
    }
}

impl Vcpu for KvmVcpu {
    fn attach_to_thread(&mut self) -> Result<Box<dyn VcpuInterrupter>, HypervisorError> {
        interruption::allow(&self.file)?;
        Ok(Box::new(TimerInterrupter::of_current_thread()?))
    }

    fn run(&mut self, devices: &dyn DeviceAccess) -> Result<VcpuStop, HypervisorError> {
        loop {
            match self.enter(devices)? {
                Next::Continue => {}
                Next::Port(access) => self.access_port(&access, devices),
                Next::Stop(stop) => return Ok(stop),
                Next::InternalError => return Err(self.internal_error()),
            }
        }
    }

    fn state(&self) -> Result<VcpuState, HypervisorError> {
        self.read_state()
    }

    fn set_state(&self, state: &VcpuState) -> Result<(), HypervisorError> {
        self.write_state(state)
    }

    fn set_availability(&mut self, availability: VcpuAvailability) -> Result<(), HypervisorError> {
        self.change_availability(availability)
    }

    fn clock(&self, at: &ClockReading) -> Result<VcpuClock, HypervisorError> {
        self.read_clock(at)
    }

    fn set_clock(&self, clock: &VcpuClock, at: &ClockReading) -> Result<(), HypervisorError> {
        self.write_clock(clock, at)
    }

    fn set_debugging(&self, debugging: Option<&Debugging>) -> Result<(), HypervisorError> {
        architecture::set_debugging(&self.file, debugging)
    }

    fn statistics(&self) -> Option<Box<dyn StatisticsSource>> {
        let file = StatisticsFile::open(&self.file)?;
        Some(Box::new(file))
    }

    fn report_pause(&self) {
        architecture::report_pause(&self.file);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lost_guest_memory_differs_from_a_refused_request() {
        let is_lost = |number| {
            let error = interrupted(io::Error::from_raw_os_error(number)).err();
            error.unwrap().is_unreadable_memory()
        };
        assert!(is_lost(libc::EFAULT));
        assert!(!is_lost(libc::EINVAL));
    }
}
