//! Stops of the guest, and their reports to the debugger.

use std::fmt::Write;

use super::answers::thread;
use super::{CRASHED, Exception, INTERRUPTED, Motion, Session, State, Stop, TRAPPED, Trap};
use crate::command::Kind;
use crate::exception_entry::enter_exception;
use crate::{Access, Architecture, Guest, HardwareBreakpoint, Request};

/// The number of the x86-64 exception `#BP`.
const BREAKPOINT_EXCEPTION: u32 = 3;

/// The bit of DR6 that reports a single step.
const SINGLE_STEP: u64 = 1 << 14;

/// The position of the exception class in an aarch64 syndrome.
const CLASS_SHIFT: u32 = 26;

/// The reason for a stop that concerns one vCPU.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Reason {
    /// The step is complete.
    Step,
    /// The vCPU has reached a software breakpoint, as the debugger sees it.
    SoftwareBreakpoint,
    /// The vCPU has reached a hardware breakpoint.
    HardwareBreakpoint,
    /// The vCPU has accessed this watched address.
    Watchpoint(Access, u64),
}

impl Session {
    /// Processes a stop of the guest, with all traps of its vCPUs since it last continued. Returns
    /// a request if the guest must continue at once, because it has caused all traps for itself. If
    /// the guest was already stopped, the debugger receives no report.
    pub fn stopped(
        &mut self,
        guest: &mut dyn Guest,
        stop: Stop,
        traps: &[(usize, Trap)],
    ) -> Option<Request> {
        self.registers.clear();
        if stop == Stop::Reboot {
            self.interrupt_masks.clear();
            self.unreported.clear();
            self.exceptions.clear();
        }
        let State::Running(motions) = &mut self.state else {
            return None;
        };
        let motions = std::mem::take(motions);
        self.state = State::Stopped;
        self.restore_interrupts(guest);
        let mut reasons = Vec::new();
        for (vcpu, trap) in traps.iter().filter(|_| stop != Stop::Reboot) {
            let is_step = motions.contains(&(*vcpu, Motion::Step));
            match self.reason(*vcpu, *trap, is_step, guest) {
                Some(reason) => reasons.push((*vcpu, reason)),
                None => self.return_to_guest(*vcpu, *trap, guest),
            }
        }
        let mut stopped = Self::stopped_guest(&mut self.registers, guest);
        self.breakpoints.restore(&mut stopped);
        let steps = |(_, reason): &&(usize, Reason)| *reason == Reason::Step;
        let first = reasons.iter().find(steps).or(reasons.first()).copied();
        self.keep_unreported(&reasons, first);
        if let Some((vcpu, reason)) = first {
            self.exceptions
                .retain(|_, exception| *exception != Exception::Breakpoint);
            self.report(vcpu, reason, guest);
            return None;
        }
        let signal = match stop {
            Stop::Trap => return Some(self.resume(motions, guest)),
            Stop::Pause => INTERRUPTED,
            Stop::Reboot => TRAPPED,
            Stop::Panic => CRASHED,
        };
        self.exceptions
            .retain(|_, exception| *exception != Exception::Breakpoint);
        self.last_stop = self.stop_report(guest, signal, None);
        self.send(&self.last_stop.clone());
        None
    }

    /// Returns the reason of a trap, or `None` if the guest has caused it for itself.
    fn reason(
        &mut self,
        vcpu: usize,
        trap: Trap,
        is_step: bool,
        guest: &mut dyn Guest,
    ) -> Option<Reason> {
        match trap {
            Trap::X86_64 {
                exception: BREAKPOINT_EXCEPTION,
                ..
            } => self.software_breakpoint(vcpu, guest),
            Trap::X86_64 { dr6, .. } => {
                let mut slots = self.breakpoints.hardware().iter().enumerate();
                let hit = slots.find(|(slot, _)| *slot < 4 && dr6 >> slot & 1 != 0);
                if let Some((_, hit)) = hit {
                    return Some(self.hardware_reason(hit.access, hit.address));
                }
                (is_step && dr6 & SINGLE_STEP != 0).then_some(Reason::Step)
            }
            Trap::Aarch64 { syndrome, address } => match syndrome >> CLASS_SHIFT {
                0x3c => self.software_breakpoint(vcpu, guest),
                0x30 | 0x31 => {
                    let mut guest = Self::stopped_guest(&mut self.registers, guest);
                    let address = guest.registers(vcpu).ok()?.program_counter();
                    let hardware = self.breakpoints.hardware().iter();
                    let mut hits = hardware
                        .filter(|hit| (hit.access, hit.address) == (Access::Execute, address));
                    let hit = hits.next()?;
                    Some(self.hardware_reason(hit.access, address))
                }
                0x32 | 0x33 => is_step.then_some(Reason::Step),
                0x34 | 0x35 => {
                    let hit = nearest_watchpoint(self.breakpoints.hardware(), address)?;
                    let end = hit.address.saturating_add(hit.length.into());
                    let address = if (hit.address..end).contains(&address) {
                        address
                    } else {
                        hit.address
                    };
                    Some(Reason::Watchpoint(hit.access, address))
                }
                _ => None,
            },
        }
    }

    /// Returns the reason for a breakpoint instruction, unless it belongs to the guest.
    fn software_breakpoint(&mut self, vcpu: usize, guest: &mut dyn Guest) -> Option<Reason> {
        let mut guest = Self::stopped_guest(&mut self.registers, guest);
        let address = guest.registers(vcpu).ok()?.program_counter();
        let is_own = self.breakpoints.is_inserted_at(&mut guest, vcpu, address);
        is_own.then_some(Reason::SoftwareBreakpoint)
    }

    /// Returns the reason for a hardware breakpoint. It can take the place of a software
    /// breakpoint, which the debugger then expects in the report.
    fn hardware_reason(&self, access: Access, address: u64) -> Reason {
        if access != Access::Execute {
            return Reason::Watchpoint(access, address);
        }
        let location = self.breakpoints.location(address, access);
        match location.map(|location| location.kind) {
            Some(Kind::Software) => Reason::SoftwareBreakpoint,
            _ => Reason::HardwareBreakpoint,
        }
    }

    /// Returns an exception to the guest that has caused it.
    fn return_to_guest(&mut self, vcpu: usize, trap: Trap, guest: &mut dyn Guest) {
        match trap {
            Trap::X86_64 { exception, dr6 } => {
                let exception = match exception {
                    BREAKPOINT_EXCEPTION => Exception::Breakpoint,
                    _ => Exception::Debug(dr6),
                };
                self.exceptions.insert(vcpu, exception);
            }
            Trap::Aarch64 { syndrome, address } => {
                let mut guest = Self::stopped_guest(&mut self.registers, guest);
                if let Ok(mut registers) = guest.registers(vcpu) {
                    enter_exception(&mut registers, syndrome, address);
                    // If the hypervisor refuses this, the vCPU reaches the same trap again.
                    let _ = guest.set_registers(vcpu, &registers);
                }
            }
        }
    }

    /// Keeps the watchpoints that the next report does not contain. On x86-64, the access is
    /// complete, so the vCPU would not reach the watchpoint again. It does reach all other
    /// breakpoints again.
    fn keep_unreported(&mut self, reasons: &[(usize, Reason)], reported: Option<(usize, Reason)>) {
        if self.architecture != Architecture::X86_64 {
            return;
        }
        for (vcpu, reason) in reasons {
            let is_watchpoint = matches!(reason, Reason::Watchpoint(..));
            if is_watchpoint && reported != Some((*vcpu, *reason)) {
                self.unreported.insert(*vcpu, *reason);
            }
        }
    }

    /// Returns the next watchpoint without a report, if its vCPU is to continue. Forgets those that
    /// the debugger has removed, because a later watchpoint can have the same address.
    pub(super) fn next_unreported(
        &mut self,
        motions: &[(usize, Motion)],
    ) -> Option<(usize, Reason)> {
        let breakpoints = &self.breakpoints;
        self.unreported.retain(|_, reason| {
            // Part of the watched range can precede the reported address.
            matches!(*reason, Reason::Watchpoint(access, address)
                if breakpoints.location(address, access).is_some())
        });
        let mut unreported = self.unreported.iter();
        let (vcpu, reason) =
            unreported.find(|(vcpu, _)| motions.iter().any(|(moving, _)| moving == *vcpu))?;
        let next = (*vcpu, *reason);
        self.unreported.remove(&next.0);
        Some(next)
    }

    /// Reports a stop of a vCPU, and selects this vCPU.
    pub(super) fn report(&mut self, vcpu: usize, reason: Reason, guest: &mut dyn Guest) {
        self.selected = vcpu;
        self.last_stop = self.stop_report(guest, TRAPPED, Some(reason));
        self.send(&self.last_stop.clone());
    }

    /// Returns the report of a stop: the signal, the thread, the registers that a debugger always
    /// reads first, and the reason.
    pub(super) fn stop_report(
        &mut self,
        guest: &mut dyn Guest,
        signal: u8,
        reason: Option<Reason>,
    ) -> Vec<u8> {
        let vcpus = guest.vcpus();
        if !vcpus.contains(&self.selected) {
            self.selected = vcpus.first().copied().unwrap_or_default();
        }
        let mut report = format!("T{signal:02x}thread:{};", thread(self.selected));
        let numbers: [usize; 3] = match self.architecture {
            // `rbp`, `rsp` and `rip`.
            Architecture::X86_64 => [6, 7, 16],
            // `x29`, `sp` and `pc`.
            Architecture::Aarch64 => [29, 31, 32],
        };
        let mut guest = Self::stopped_guest(&mut self.registers, guest);
        if let Ok(registers) = guest.registers(self.selected) {
            for number in numbers {
                let value = registers.encode(number).unwrap_or_default();
                let value = String::from_utf8_lossy(&value).into_owned();
                // A write to a string cannot fail.
                let _ = write!(report, "{number:x}:{value};");
            }
        }
        report.push_str(&self.reason_text(reason));
        report.into()
    }

    /// Returns the text of a reason in a report. It is empty if the debugger does not understand
    /// the reason, or needs none.
    fn reason_text(&self, reason: Option<Reason>) -> String {
        match reason {
            Some(Reason::SoftwareBreakpoint) if self.features.software_breakpoints => {
                "swbreak:;".to_owned()
            }
            Some(Reason::HardwareBreakpoint) if self.features.hardware_breakpoints => {
                "hwbreak:;".to_owned()
            }
            Some(Reason::Watchpoint(access, address)) => {
                let name = match access {
                    Access::Read => "rwatch",
                    Access::ReadWrite => "awatch",
                    Access::Write | Access::Execute => "watch",
                };
                format!("{name}:{address:x};")
            }
            _ => String::new(),
        }
    }
}

/// Returns the watchpoint next to an accessed address. The processor may report any address of an
/// access that includes the watched memory.
fn nearest_watchpoint(hardware: &[HardwareBreakpoint], address: u64) -> Option<HardwareBreakpoint> {
    let watchpoints = hardware.iter().filter(|hit| hit.access != Access::Execute);
    watchpoints.copied().min_by_key(|hit| {
        let last = hit
            .address
            .saturating_add(hit.length.saturating_sub(1).into());
        address.abs_diff(address.clamp(hit.address, last))
    })
}
