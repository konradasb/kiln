//! The number of vCPUs, the memory size and the balloon of a running VM.

use std::time::Duration;

use kiln_balloon::GuestStatistics;
use kiln_error_codes::ErrorCode;
use kiln_spec::SpecError;
use kiln_units::ByteSize;
use thiserror::Error;

use super::{Phase, StopReason, Vm, VmState};
use crate::MachineError;
use crate::machine::{MemoryDevices, MemoryGrowth, Parts};

/// The time limit for the guest to report its memory statistics. Other requests for the VM wait in
/// the meantime.
const PATIENCE: Duration = Duration::from_millis(100);

/// New sizes for a guest. A missing one stays the same.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct NewSizes {
    /// The number of vCPUs.
    pub vcpus: Option<u32>,
    /// The memory size of the guest.
    pub memory: Option<ByteSize>,
    /// The size of the balloon.
    pub balloon: Option<ByteSize>,
}

/// The state of a balloon, with the memory statistics of the guest.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BalloonState {
    /// The requested size.
    pub target: ByteSize,
    /// The current size, as reported by the guest.
    pub size: ByteSize,
    /// The memory statistics, if the guest is running and has responded in time.
    pub statistics: Option<GuestStatistics>,
}

/// The reason why an operation on the memory or the vCPUs of a guest failed.
#[derive(Debug, Error)]
pub enum GuestResourceError {
    /// The VM has no balloon.
    #[error("the VM has no balloon: its spec does not contain `balloon`")]
    NoBalloon,
    /// The machine no longer exists, and neither does its memory.
    #[error("the VM has stopped, and its machine no longer exists")]
    MachineGone,
    /// The guest is not running, so it cannot report its free memory.
    #[error("the VM is {state}, so its guest cannot report free memory")]
    NotRunning {
        /// The state of the VM.
        state: VmState,
    },
    /// The back end of a vhost-user device cannot log its writes, and those to free memory would be
    /// lost.
    #[error("the back end of the vhost-user device `{device}` cannot log its memory writes")]
    WritesOfBackEnd {
        /// The ID of the device.
        device: String,
    },
    /// A snapshot is in progress, and the VM cannot be paused for another operation.
    #[error("a snapshot of the VM is in progress")]
    SnapshotInProgress,
    /// A debugger is attached to the VM, and controls when the guest runs.
    #[error("a debugger is attached to the VM")]
    DebuggerAttached,
    /// The machine failed to perform the operation.
    #[error(transparent)]
    Machine(#[from] MachineError),
    /// The requested size is invalid.
    #[error(transparent)]
    Invalid(#[from] SpecError),
}

impl GuestResourceError {
    /// Returns the error code.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::NoBalloon => ErrorCode::NoBalloon,
            Self::MachineGone | Self::NotRunning { .. } => ErrorCode::StateNotAllowed,
            Self::WritesOfBackEnd { .. } => ErrorCode::HiddenByBackEnd,
            Self::SnapshotInProgress => ErrorCode::SnapshotInProgress,
            Self::DebuggerAttached => ErrorCode::DebuggerAttached,
            Self::Machine(error) => error.code(),
            Self::Invalid(error) => error.code(),
        }
    }

    /// Returns the fix, if the text of the error does not contain it.
    #[must_use]
    pub fn fix(&self) -> Option<String> {
        match self {
            Self::Machine(error) => error.fix(),
            Self::Invalid(error) => error.fix(),
            _ => None,
        }
    }
}

impl Vm {
    /// Requests new sizes from the guest, which also apply after a reboot. The guest adapts in the
    /// background, and keeps memory that it cannot free. It can use additional vCPUs at once.
    ///
    /// # Errors
    ///
    /// Fails without any change if one of the sizes is invalid. If the machine itself fails, the VM
    /// has stopped.
    pub fn resize(&mut self, sizes: NewSizes) -> Result<(), GuestResourceError> {
        let mut spec = self.spec.clone();
        let devices = self.memory_devices();
        let devices = devices.ok_or(GuestResourceError::MachineGone)?;
        if let Some(size) = sizes.memory {
            // Without hotplug memory, the size is the one at the boot.
            let growth = devices.growth();
            let boot_size = growth.map_or(spec.memory.size, MemoryGrowth::boot_size);
            spec.memory = spec.memory.resized(size, boot_size)?;
        }
        if let Some(size) = sizes.balloon {
            let balloon = spec.balloon.as_mut();
            balloon.ok_or(GuestResourceError::NoBalloon)?.size = size;
        }
        if let Some(count) = sizes.vcpus {
            spec.cpu = spec.cpu.resized(count)?;
        }
        spec.validate()?;
        if let (Some(growth), Some(size)) = (devices.growth(), sizes.memory) {
            growth.request(size);
        }
        if let (Some(balloon), Some(size)) = (devices.balloon(), sizes.balloon) {
            balloon.set_target(size);
        }
        self.set_spec(spec);
        if let Some(count) = sizes.vcpus {
            self.is_changing_vcpus = true;
            self.request_vcpus(count)?;
        }
        Ok(())
    }

    /// Returns the number of vCPUs that the guest may use. After [`Self::resize`] to a smaller
    /// number, this differs from the spec until the guest has released the others.
    #[must_use]
    pub fn vcpu_count(&self) -> u32 {
        self.parts().map_or(self.spec.cpu.count, Parts::vcpu_count)
    }

    /// Returns the requested number of vCPUs as soon as the guest has it, once for each request.
    pub fn take_resized_vcpus(&mut self) -> Option<u32> {
        let count = self.vcpu_count();
        let is_reached = self.is_changing_vcpus && count == self.spec.cpu.count;
        self.is_changing_vcpus &= !is_reached;
        is_reached.then_some(count)
    }

    /// Requests the guest to use this number of vCPUs. Ends the VM if this fails.
    fn request_vcpus(&mut self, count: u32) -> Result<(), GuestResourceError> {
        if let Phase::Running(machine) = &mut self.phase {
            if let Err(error) = machine.request_vcpus(count) {
                self.end(StopReason::Failed, Some(error));
                return Err(GuestResourceError::MachineGone);
            }
        } else if let Some(parts) = self.parts() {
            parts.request_vcpus(count);
        }
        Ok(())
    }

    /// Runs the vCPUs that the guest may use, and stops the others. Ends the VM if this fails.
    pub(super) fn update_vcpus(&mut self) {
        if let Phase::Running(machine) = &mut self.phase
            && let Err(error) = machine.update_vcpus()
        {
            self.end(StopReason::Failed, Some(error));
        }
    }

    /// Returns the current memory size of the guest. After [`Self::resize`], this differs from the
    /// spec until the guest has adapted, which may never happen.
    #[must_use]
    pub fn memory_size(&self) -> ByteSize {
        let growth = self.memory_devices().and_then(MemoryDevices::growth);
        growth.map_or(self.spec.memory.size, MemoryGrowth::current_size)
    }

    /// Returns the memory size with which the guest last reached the requested size, once for each
    /// such event. Several events between two calls count as one.
    pub fn take_resized_memory(&mut self) -> Option<ByteSize> {
        self.resized_memory.take()
    }

    /// Records that the guest has reached the requested size, with this much memory added since the
    /// boot.
    pub(super) fn end_resize(&mut self, plugged: ByteSize) {
        let growth = self.memory_devices().and_then(MemoryDevices::growth);
        let size = growth.and_then(|growth| growth.boot_size().checked_add(plugged));
        self.resized_memory = size.or(self.resized_memory);
    }

    /// Returns the state of the balloon, with the memory statistics of the guest.
    ///
    /// # Errors
    ///
    /// Fails if the VM has no balloon.
    pub fn balloon_state(&self) -> Result<BalloonState, GuestResourceError> {
        let devices = self.memory_devices();
        let devices = devices.ok_or(GuestResourceError::MachineGone)?;
        let balloon = devices.balloon().ok_or(GuestResourceError::NoBalloon)?;
        let is_running = matches!(self.phase, Phase::Running(_));
        Ok(BalloonState {
            target: balloon.target(),
            statistics: is_running.then(|| balloon.statistics(PATIENCE)).flatten(),
            size: balloon.size(),
        })
    }

    /// Returns the devices that change the memory size, unless the machine has been dropped.
    fn memory_devices(&self) -> Option<&MemoryDevices> {
        self.parts().map(Parts::memory_devices)
    }
}

#[cfg(test)]
mod tests;
