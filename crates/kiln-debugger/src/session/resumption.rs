//! The continuation of the guest.

use super::{Motion, Request, Session, State, VcpuRun};
use crate::command::{Action, Thread};
use crate::hexadecimal::encode;
use crate::interrupt_mask::uses_interrupt_mask;
use crate::{Architecture, Guest, Registers};

/// The bits of the aarch64 processor state that mask interrupts and fast interrupts.
const INTERRUPT_MASKS: u64 = 0b11 << 6;

/// The size of the exception vectors of aarch64.
const VECTORS_SIZE: u64 = 0x800;

/// A step of a vCPU with masked interrupts.
#[derive(Clone, Copy, Debug)]
pub(super) struct MaskedStep {
    /// The address of the instruction.
    instruction: u64,
    /// The interrupt masks before the step.
    masks: u64,
}

impl MaskedStep {
    /// Returns whether the instruction has caused an exception. The code of the exception vectors
    /// can also be stepped. Only an exception stores the address of the instruction, or that of the
    /// next one after a system call, as the address to return to.
    fn has_caused_exception(self, registers: &Registers) -> bool {
        let vectors = registers.value("VBAR_EL1");
        let offset = registers.program_counter().checked_sub(vectors);
        let return_offset = registers.value("ELR_EL1").checked_sub(self.instruction);
        offset.is_some_and(|offset| offset < VECTORS_SIZE) && matches!(return_offset, Some(0 | 4))
    }
}

impl Session {
    /// Lets the guest continue. The first action that matches a vCPU applies to it.
    pub(super) fn run(
        &mut self,
        actions: &[(Action, Thread)],
        guest: &mut dyn Guest,
    ) -> Option<Request> {
        let mut motions = Vec::new();
        for vcpu in guest.vcpus() {
            let mut actions = actions.iter();
            if let Some((action, _)) = actions.find(|(_, threads)| threads.contains(vcpu)) {
                let motion = match action {
                    Action::Continue => Motion::Continue,
                    Action::Step => Motion::Step,
                };
                motions.push((vcpu, motion));
            }
        }
        if motions.is_empty() {
            self.send(b"E16");
            return None;
        }
        if let Some((vcpu, reason)) = self.next_unreported(&motions) {
            self.report(vcpu, reason, guest);
            return None;
        }
        Some(self.resume(motions, guest))
    }

    /// Prepares the guest for its next run.
    pub(super) fn resume(
        &mut self,
        motions: Vec<(usize, Motion)>,
        guest: &mut dyn Guest,
    ) -> Request {
        if self.architecture == Architecture::Aarch64 {
            let steps = motions.iter().filter(|(_, motion)| *motion == Motion::Step);
            for (vcpu, _) in steps {
                self.mask_interrupts(*vcpu, guest);
            }
        }
        let selected = self.selected;
        let mut stopped = Self::stopped_guest(&mut self.registers, guest);
        let unplaced = self.breakpoints.insert(&mut stopped, selected);
        for address in unplaced {
            // The guest can cause traps without end while the debugger reads nothing.
            if !self.accepts_input() {
                break;
            }
            let text = format!("Kiln cannot set the breakpoint at {address:#x} at the moment.\n");
            self.send(&[b"O", &encode(text.as_bytes())[..]].concat());
        }
        let vcpus = motions.iter().map(|(vcpu, motion)| VcpuRun {
            vcpu: *vcpu,
            motion: *motion,
            exception: self.exceptions.remove(vcpu),
        });
        let request = Request::Run {
            vcpus: vcpus.collect(),
            hardware: self.breakpoints.hardware().to_vec(),
        };
        self.registers.clear();
        self.state = State::Running(motions);
        request
    }

    /// Masks the interrupts of a vCPU for a step, unless its instruction uses the mask. Without
    /// this, a step ends in the handler of the timer. Failures have only this consequence.
    fn mask_interrupts(&mut self, vcpu: usize, guest: &mut dyn Guest) {
        let mut guest = Self::stopped_guest(&mut self.registers, guest);
        let Ok(mut registers) = guest.registers(vcpu) else {
            return;
        };
        let instruction = guest.read(vcpu, registers.program_counter(), 4);
        let instruction = instruction.ok().and_then(|bytes| bytes.try_into().ok());
        if instruction.is_none_or(|bytes| uses_interrupt_mask(u32::from_le_bytes(bytes))) {
            return;
        }
        let state = registers.value("cpsr");
        if state & INTERRUPT_MASKS == INTERRUPT_MASKS {
            return;
        }
        registers.set_value("cpsr", state | INTERRUPT_MASKS);
        if guest.set_registers(vcpu, &registers).is_ok() {
            let step = MaskedStep {
                instruction: registers.program_counter(),
                masks: state & INTERRUPT_MASKS,
            };
            self.interrupt_masks.insert(vcpu, step);
        }
    }

    /// Restores the interrupt masks after a step. If the instruction has caused an exception, the
    /// mask is in the saved processor state.
    pub(super) fn restore_interrupts(&mut self, guest: &mut dyn Guest) {
        let mut guest = Self::stopped_guest(&mut self.registers, guest);
        while let Some((vcpu, step)) = self.interrupt_masks.pop_first() {
            let Ok(mut registers) = guest.registers(vcpu) else {
                continue;
            };
            let name = if step.has_caused_exception(&registers) {
                "SPSR_EL1"
            } else {
                "cpsr"
            };
            let state = registers.value(name);
            registers.set_value(name, state & !INTERRUPT_MASKS | step.masks);
            // The hypervisor has accepted the same change before the step.
            let _ = guest.set_registers(vcpu, &registers);
        }
    }
}
