//! Hotplug of vCPUs.
//!
//! A machine has all possible vCPUs from the start, each with its thread. The threads of vCPUs that
//! the guest may not use wait. The guest cannot exceed its number of vCPUs, even if it ignores the
//! ACPI tables and starts such a vCPU itself. On aarch64, it receives an error for this attempt.
//! See decisions 0137 and 0197.

use std::sync::Arc;

use kiln_devices::{ProcessorController, RemovalObserver};

use super::{MachineError, Parts, RunningMachine};
use crate::MachineEvent;
use crate::events::EventSender;

impl RemovalObserver for EventSender {
    fn vcpu_released(&self) {
        self.send(MachineEvent::VcpuReleased);
    }
}

impl Parts {
    /// Requests the guest to use this number of vCPUs. A running machine requires
    /// [`RunningMachine::request_vcpus`] instead. Has no effect without hotplug of vCPUs.
    pub(crate) fn request_vcpus(&self, count: u32) {
        if let Some(controller) = self.board.processor_controller() {
            controller.request(usize::try_from(count).unwrap_or(usize::MAX));
        }
    }

    /// Returns the number of vCPUs that the guest may use.
    pub(crate) fn vcpu_count(&self) -> u32 {
        let controller = self.board.processor_controller();
        let count = controller.map(|controller| controller.usable_count());
        let count = count.and_then(|count| u32::try_from(count).ok());
        count.unwrap_or(self.spec.cpu.count)
    }

    /// Returns a function that tells whether the vCPU with an index may run.
    pub(super) fn usable_vcpus(&self) -> impl Fn(usize) -> bool + use<> {
        let is_used = self.vcpus_of_guest();
        let held = self.held_vcpus.clone();
        move |index| is_used(index) && !held.contains(&index)
    }

    /// Returns a function that tells whether the guest may use the vCPU with an index.
    pub(super) fn vcpus_of_guest(&self) -> impl Fn(usize) -> bool + use<> {
        let controller = self.board.processor_controller().map(Arc::clone);
        move |index| {
            let controller: Option<&ProcessorController> = controller.as_deref();
            controller.is_none_or(|controller| controller.is_usable(index))
        }
    }
}

impl RunningMachine {
    /// Requests the guest to use this number of vCPUs. It can use additional ones at once. Has no
    /// effect without hotplug of vCPUs.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses to make a vCPU available, or if a vCPU does not stop. The caller
    /// must then drop the machine.
    pub(crate) fn request_vcpus(&mut self, count: u32) -> Result<(), MachineError> {
        // The guest can start an additional vCPU as soon as it detects the request.
        let is_used = self.parts.vcpus_of_guest();
        let is_requested = |index| u32::try_from(index).is_ok_and(|index| index < count);
        self.vcpus
            .withhold_except(|index| is_used(index) || is_requested(index))?;
        self.parts.request_vcpus(count);
        self.update_vcpus()
    }

    /// Runs the vCPUs that the guest may use, and stops the others.
    ///
    /// The guest can release a vCPU that still waits for the memory server, for example in code
    /// that it executes for the first time. This method does not wait for this vCPU, whose stop
    /// causes another [`MachineEvent::VcpuReleased`].
    ///
    /// # Errors
    ///
    /// Fails if the thread of a vCPU has ended. The caller must then drop the machine.
    pub(crate) fn update_vcpus(&mut self) -> Result<(), MachineError> {
        self.vcpus.run_only(self.parts.usable_vcpus())?;
        // This skips the vCPUs that are still running, including one that the guest has released
        // between the two calls. Their events cause another update.
        Ok(self.vcpus.withhold_except(self.parts.vcpus_of_guest())?)
    }

    /// Ends the threads of all vCPUs, as after a failure of the host.
    #[cfg(test)]
    pub(crate) fn end_vcpu_threads(&mut self) {
        self.vcpus.end_threads();
    }
}
