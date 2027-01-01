//! Reactions of a VM to machine events, such as a guest reboot, a power-off, a vCPU failure or the
//! progress of a snapshot.

use std::mem;
use std::time::Duration;

use kiln_debugger::Stop as DebuggerStop;
use kiln_memory::{GuestMemory, MemoryError, MemoryState};
use kiln_spec::OnReboot;
use kiln_trace::{TraceContext, enter};

use super::{Phase, StopReason, Vm};
use crate::machine::Parts;
use crate::{MachineError, MachineEvent, MachineEvents, PausedMachine};

impl Vm {
    /// Processes all pending machine events, and halts the VM if its deadline has passed.
    pub fn take_events(&mut self) {
        self.process_events();
        // A snapshot may have postponed the removal of a device.
        self.remove_ejected();
        self.stop_for_debugger();
    }

    /// Does the same as [`Self::take_events`], but keeps the devices that the guest has released.
    pub(super) fn process_events(&mut self) {
        self.meet_deadline();
        while let Some(event) = self.events().and_then(MachineEvents::take) {
            self.take_event(event);
        }
        // A device or Kiln itself may have detected a loss of memory, for which there is no event.
        let content = self.memory().map(GuestMemory::check_content);
        if let Some(Err(error)) = content {
            self.end(StopReason::Failed, Some(error.into()));
        }
        self.catch_up_after_sleep();
        self.check_files();
        self.start_waiting_devices();
    }

    /// Returns the time until the next call of [`Self::take_events`] that is necessary without an
    /// event. Returns `None` if there is no need for one.
    #[must_use]
    pub fn time_to_next_check(&self) -> Option<Duration> {
        let times = [self.time_to_file_check(), self.time_to_device_start()];
        times.into_iter().flatten().min()
    }

    /// Returns whether the guest kernel has panicked since the last call.
    pub fn take_panic(&mut self) -> bool {
        mem::take(&mut self.is_panic_unreported)
    }

    /// Processes one event.
    pub(super) fn take_event(&mut self, event: MachineEvent) {
        let _entered = enter(self.trace_of(&event));
        let Some(event) = self.defer_ending(event) else {
            return;
        };
        match event {
            MachineEvent::GuestPanicked => self.react_to_panic(),
            MachineEvent::VcpuTrapped { vcpu_index, trap } => self.note_trap(vcpu_index, trap),
            MachineEvent::SnapshotProgress(progress) => self.note_progress(progress),
            MachineEvent::MemoryCopied { id, result } => self.go_on_with_live_copy(id, result),
            MachineEvent::SnapshotCaptured { id } => self.go_on_during_copy(id),
            MachineEvent::SnapshotEnded { id, result } => self.end_snapshot(id, result),
            MachineEvent::VmSent(vm) => self.release_vm(vm),
            MachineEvent::VmHandedOver {
                description,
                handover,
            } => self.end_handover(description, handover),
            MachineEvent::MemoryRestored => {
                self.is_memory_restored = true;
                if let Some(parts) = self.parts() {
                    parts.end_unused_log();
                }
            }
            // The caller removes the device.
            MachineEvent::DeviceEjected => {}
            MachineEvent::EjectedDisksWritten => {
                if let Some(parts) = self.parts_mut() {
                    parts.end_writes_of_ejected();
                }
            }
            MachineEvent::VcpuReleased => self.update_vcpus(),
            MachineEvent::MemoryResized { plugged } => self.end_resize(plugged),
            MachineEvent::Reset if self.spec.lifecycle.on_reboot == OnReboot::Restart => {
                self.reboot();
            }
            // The panic is the cause, however the kernel stops the machine afterwards.
            MachineEvent::Reset | MachineEvent::PowerOff | MachineEvent::VcpuShutDown { .. }
                if self.has_panicked() =>
            {
                self.end(StopReason::Crashed, Some(MachineError::GuestPanicked));
            }
            MachineEvent::Reset => self.end(StopReason::Rebooted, None),
            MachineEvent::PowerOff => self.end(StopReason::PoweredOff, None),
            MachineEvent::EndKey => self.end(StopReason::Killed, None),
            MachineEvent::LoadFailed { source } => {
                self.end(StopReason::Failed, Some(source.into()));
            }
            // A reboot replaces the memory. It can overlap with the loss, and then precedes the
            // event.
            MachineEvent::MemoryLost { .. } if self.is_memory_whole() => {}
            MachineEvent::MemoryLost { source } => {
                let error = MachineError::Memory(MemoryError::Lost { cause: source });
                self.end(StopReason::Failed, Some(error));
            }
            MachineEvent::MemoryNotRestored { source } => {
                self.end(StopReason::Failed, Some(source.into()));
            }
            MachineEvent::DiskNotServed { id, path, source } => {
                let source = source.into();
                self.end(
                    StopReason::Failed,
                    Some(MachineError::Disk { id, path, source }),
                );
            }
            MachineEvent::VcpuShutDown { vcpu_index } => {
                let error = MachineError::GuestShutDown { vcpu_index };
                self.end(StopReason::Crashed, Some(error));
            }
            MachineEvent::VcpuFailed { vcpu_index, source } => {
                let error = MachineError::VcpuFailed { vcpu_index, source };
                self.end(StopReason::Failed, Some(error));
            }
        }
    }

    /// Returns whether no memory of the guest is lost. The sender of [`MachineEvent::MemoryLost`]
    /// records the loss in the memory first.
    fn is_memory_whole(&self) -> bool {
        self.memory()
            .is_some_and(|memory| memory.check_content().is_ok())
    }

    /// Defers the reaction to an event with which the guest stops its machine, if a snapshot, the
    /// debugger, or the crash dump or snapshot of a panic precedes it. Returns the event if nothing
    /// does.
    fn defer_ending(&mut self, event: MachineEvent) -> Option<MachineEvent> {
        let is_ending = matches!(
            event,
            MachineEvent::Reset | MachineEvent::PowerOff | MachineEvent::VcpuShutDown { .. }
        );
        if !is_ending {
            return Some(event);
        }
        if self.is_copying_disks() {
            self.postpone(event);
        } else if self.has_due_panic() && self.has_debugger() {
            // The debugger first receives the panic.
            self.note_ending(event);
        } else if self.has_due_panic() {
            // The dump or snapshot must contain the memory before the reset.
            self.save_after_panic(Some(Box::new(event)));
        } else {
            return Some(event);
        }
        None
    }

    /// Returns the trace to which the reaction to an event belongs: that of the request for the
    /// snapshot, if the event is about it. A guest can cause the other events, and guests must not
    /// be able to create spans.
    fn trace_of(&self, event: &MachineEvent) -> Option<TraceContext> {
        match event {
            MachineEvent::MemoryCopied { .. }
            | MachineEvent::SnapshotCaptured { .. }
            | MachineEvent::SnapshotEnded { .. }
            | MachineEvent::VmSent(_)
            | MachineEvent::VmHandedOver { .. }
                if !self.is_saving_after_panic() =>
            {
                self.snapshot_trace
            }
            _ => None,
        }
    }

    /// Returns whether the guest kernel has panicked since the boot. This is false for a stopped
    /// VM, whose [`Stop`](super::Stop) contains the panic.
    #[must_use]
    pub fn has_panicked(&self) -> bool {
        self.active_parts().is_some_and(Parts::has_panicked)
    }

    /// Reboots the guest in the same machine.
    fn reboot(&mut self) {
        let _ = self.interrupt_snapshot();
        let pause_limit = self.pause_limit();
        let result = match self.take_phase() {
            Phase::Running(machine) => machine
                .pause_within(pause_limit)
                .map(|machine| (machine, true)),
            // The guest requested the reboot immediately before the pause.
            Phase::Created(machine) | Phase::Paused(machine) => Ok((*machine, false)),
            phase @ (Phase::Planned(_) | Phase::Saving(_) | Phase::Stopped(..)) => {
                self.phase = phase;
                return;
            }
        };
        let result = result.and_then(|(machine, was_running)| self.restart(machine, was_running));
        if let Err(error) = result {
            self.end(StopReason::Failed, Some(error));
        }
    }

    /// Boots the guest of a paused machine again. The VM ends instead if another pending event
    /// requires it.
    fn restart(&mut self, machine: PausedMachine, was_running: bool) -> Result<(), MachineError> {
        // A guest may request a reboot in several ways, or many times. All requests count as
        // one reboot.
        let mut is_wanted = true;
        let mut failure = None;
        while let Some(event) = machine.events().take() {
            match event {
                MachineEvent::EndKey => is_wanted = false,
                MachineEvent::MemoryRestored => self.is_memory_restored = true,
                // These events occur only once.
                MachineEvent::DiskNotServed { .. } | MachineEvent::MemoryNotRestored { .. } => {
                    failure = Some(event);
                }
                _ => {}
            }
        }
        if !is_wanted {
            self.phase = Phase::Paused(Box::new(machine));
            self.end(StopReason::Killed, None);
            return Ok(());
        }
        if let Some(event) = failure {
            self.phase = Phase::Paused(Box::new(machine));
            self.take_event(event);
            return Ok(());
        }
        // The guest boots with empty memory, so the missing memory of the snapshot is no longer
        // necessary.
        let was_restoring = matches!(machine.memory().state(), MemoryState::Restoring { .. });
        let mut machine = machine.restart()?;
        if self.has_debugger() {
            machine.prepare_for_debugger()?;
            self.note_stop(DebuggerStop::Reboot);
        }
        self.is_memory_restored |= was_restoring;
        self.phase = if was_running && !self.has_debugger() {
            Phase::Running(Box::new(machine.resume()?))
        } else {
            Phase::Paused(Box::new(machine))
        };
        self.reboot_count = self.reboot_count.saturating_add(1);
        self.adopt_devices();
        Ok(())
    }
}

#[cfg(test)]
mod tests;
