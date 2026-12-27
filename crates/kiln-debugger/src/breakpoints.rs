//! Breakpoints and watchpoints.
//!
//! The breakpoint instructions are in guest memory only while the guest runs. Each stop removes
//! them, so the debugger, a snapshot, a dump and a clone always see the original instructions.
//!
//! A software breakpoint needs the physical address of its instruction. At the first instruction of
//! a boot, the kernel has not mapped itself yet. Until it has, a hardware breakpoint with the
//! virtual address takes the place of the software breakpoint.

use kiln_units::GuestAddress;

use crate::command::{Kind, Location};
use crate::stopped_guest::StoppedGuest;
use crate::{Architecture, GuestError};

/// The maximum number of breakpoints.
const MAX_BREAKPOINTS: usize = 1024;

/// The maximum size of one hardware watchpoint.
const MAX_WATCHED_SIZE: u64 = 8;

/// A breakpoint or a watchpoint of the processor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HardwareBreakpoint {
    /// The virtual address, a multiple of `length`.
    pub address: u64,
    /// The size of the watched memory: 1, 2, 4 or 8. It has no meaning for [`Access::Execute`].
    pub length: u8,
    /// The accesses that stop the vCPU.
    pub access: Access,
}

/// The accesses that stop a vCPU.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Access {
    /// The execution of the instruction at the address. The vCPU stops before it.
    Execute,
    /// Writes.
    Write,
    /// Reads. The processors of x86-64 do not support this.
    Read,
    /// Reads and writes.
    ReadWrite,
}

/// The number of hardware breakpoints that a vCPU supports.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HardwareSlots {
    /// Breakpoints and watchpoints share the same registers, as on x86-64.
    Shared(usize),
    /// Breakpoints and watchpoints have separate registers, as on aarch64.
    Separate {
        /// The number of breakpoints.
        breakpoints: usize,
        /// The number of watchpoints.
        watchpoints: usize,
    },
}

impl HardwareSlots {
    /// Returns whether the vCPU supports all of these breakpoints at the same time.
    fn are_sufficient_for(self, breakpoints: &[HardwareBreakpoint]) -> bool {
        let executes = |breakpoint: &&HardwareBreakpoint| breakpoint.access == Access::Execute;
        let instructions = breakpoints.iter().filter(executes).count();
        match self {
            Self::Shared(count) => breakpoints.len() <= count,
            Self::Separate {
                breakpoints: count,
                watchpoints,
            } => {
                instructions <= count
                    && breakpoints.len().saturating_sub(instructions) <= watchpoints
            }
        }
    }
}

/// A breakpoint instruction in guest memory.
#[derive(Debug)]
struct Inserted {
    /// The physical address.
    address: GuestAddress,
    /// The original instruction.
    original: Vec<u8>,
}

/// The places of all breakpoints.
#[derive(Debug, Default)]
struct Plan {
    /// The physical addresses of the breakpoint instructions.
    software: Vec<GuestAddress>,
    /// The hardware breakpoints.
    hardware: Vec<HardwareBreakpoint>,
    /// The virtual addresses of the breakpoints without a place.
    unplaced: Vec<u64>,
}

/// The breakpoints of a session.
#[derive(Debug, Default)]
pub(crate) struct Breakpoints {
    /// The breakpoints that the debugger has set.
    locations: Vec<Location>,
    /// The breakpoint instructions that are in guest memory now.
    inserted: Vec<Inserted>,
    /// The hardware breakpoints since the guest last continued.
    hardware: Vec<HardwareBreakpoint>,
}

impl Breakpoints {
    /// Adds a breakpoint. `vcpu` determines the page tables.
    pub(crate) fn set(
        &mut self,
        location: Location,
        guest: &mut StoppedGuest,
        vcpu: usize,
    ) -> Result<(), GuestError> {
        if self.locations.contains(&location) {
            return Ok(());
        }
        check(location, guest.guest().architecture())?;
        if self.locations.len() >= MAX_BREAKPOINTS {
            return Err(GuestError::TooManyBreakpoints);
        }
        self.locations.push(location);
        if self.plan(guest, vcpu).unplaced.is_empty() {
            return Ok(());
        }
        self.locations.pop();
        Err(GuestError::TooManyBreakpoints)
    }

    /// Removes a breakpoint, if it exists.
    pub(crate) fn remove(&mut self, location: Location) {
        self.locations.retain(|other| *other != location);
    }

    /// Finds a place for each breakpoint.
    fn plan(&self, guest: &mut StoppedGuest, vcpu: usize) -> Plan {
        let slots = guest.guest().hardware_slots();
        let mut plan = Plan::default();
        let is_software = |location: &&Location| location.kind == Kind::Software;
        // The others have no alternative, so they have priority for the registers.
        let others = self
            .locations
            .iter()
            .filter(|location| !is_software(location));
        for location in others.chain(self.locations.iter().filter(is_software)) {
            if location.kind == Kind::Software
                && let Some(translation) = guest.translate(vcpu, location.address)
            {
                plan.software.push(translation.address);
                continue;
            }
            let count = plan.hardware.len();
            plan.hardware.extend(hardware_for(*location));
            if !slots.are_sufficient_for(&plan.hardware) {
                plan.hardware.truncate(count);
                plan.unplaced.push(location.address);
            }
        }
        plan
    }

    /// Writes the breakpoint instructions to guest memory, before the guest continues. Returns the
    /// addresses of the breakpoints that have no effect.
    pub(crate) fn insert(&mut self, guest: &mut StoppedGuest, vcpu: usize) -> Vec<u64> {
        let instruction = instruction(guest.guest().architecture());
        let plan = self.plan(guest, vcpu);
        self.hardware = plan.hardware;
        for address in plan.software {
            // Several virtual addresses can refer to the same instruction.
            if self.has_inserted(address) {
                continue;
            }
            let mut original = vec![0; instruction.len()];
            let guest = guest.guest();
            let result = guest.read_memory(address, &mut original);
            if result.is_ok() && guest.write_memory(address, instruction).is_ok() {
                self.inserted.push(Inserted { address, original });
            }
        }
        plan.unplaced
    }

    /// Restores the original instructions, after the guest has stopped.
    pub(crate) fn restore(&mut self, guest: &mut StoppedGuest) {
        let instruction = instruction(guest.guest().architecture());
        for Inserted { address, original } in self.inserted.drain(..) {
            let mut current = vec![0; instruction.len()];
            let guest = guest.guest();
            // The guest may have replaced the instruction, for example with another program.
            if guest.read_memory(address, &mut current).is_ok() && current == instruction {
                // The memory has just been read, so it can also be written.
                let _ = guest.write_memory(address, &original);
            }
        }
    }

    /// Returns whether a breakpoint instruction was written to this address.
    fn has_inserted(&self, address: GuestAddress) -> bool {
        self.inserted
            .iter()
            .any(|inserted| inserted.address == address)
    }

    /// Returns whether the instruction at an address was a breakpoint of the debugger. This must
    /// be known before [`Self::restore`].
    pub(crate) fn is_inserted_at(
        &self,
        guest: &mut StoppedGuest,
        vcpu: usize,
        address: u64,
    ) -> bool {
        let translation = guest.translate(vcpu, address);
        translation.is_some_and(|translation| self.has_inserted(translation.address))
    }

    /// Returns the hardware breakpoints since the guest last continued.
    pub(crate) fn hardware(&self) -> &[HardwareBreakpoint] {
        &self.hardware
    }

    /// Returns the breakpoint or watchpoint of the debugger that contains an address.
    pub(crate) fn location(&self, address: u64, access: Access) -> Option<Location> {
        let mut locations = self.locations.iter().copied();
        locations.find(|location| match (location.kind, access) {
            (Kind::Software | Kind::Hardware, Access::Execute) => location.address == address,
            (Kind::Write, Access::Write)
            | (Kind::Read, Access::Read)
            | (Kind::Access, Access::ReadWrite) => address
                .checked_sub(location.address)
                .is_some_and(|offset| offset < location.length),
            _ => false,
        })
    }
}

/// Returns the breakpoint instruction of an architecture.
fn instruction(architecture: Architecture) -> &'static [u8] {
    match architecture {
        // `int3`
        Architecture::X86_64 => &[0xcc],
        // `brk #0`
        Architecture::Aarch64 => &[0x00, 0x00, 0x20, 0xd4],
    }
}

/// Checks that the processor supports a breakpoint.
fn check(location: Location, architecture: Architecture) -> Result<(), GuestError> {
    match (location.kind, architecture) {
        (Kind::Read, Architecture::X86_64) => Err(GuestError::NotSupported),
        (Kind::Software | Kind::Hardware, Architecture::Aarch64) if location.address & 3 != 0 => {
            Err(GuestError::Invalid)
        }
        (Kind::Software | Kind::Hardware, _) => Ok(()),
        _ if location.length == 0 || location.address.checked_add(location.length).is_none() => {
            Err(GuestError::Invalid)
        }
        _ => Ok(()),
    }
}

/// Returns the hardware breakpoints for a location. A watchpoint can need several of them. The
/// result is limited, but always too large for the processor if the watchpoint is.
fn hardware_for(location: Location) -> Vec<HardwareBreakpoint> {
    let access = match location.kind {
        Kind::Software | Kind::Hardware => {
            return vec![HardwareBreakpoint {
                address: location.address,
                length: 1,
                access: Access::Execute,
            }];
        }
        Kind::Write => Access::Write,
        Kind::Read => Access::Read,
        Kind::Access => Access::ReadWrite,
    };
    let mut breakpoints = Vec::new();
    let (mut address, mut rest) = (location.address, location.length);
    while rest > 0 && breakpoints.len() < 32 {
        let mut length = MAX_WATCHED_SIZE;
        while length > rest || address & length.wrapping_sub(1) != 0 {
            length >>= 1;
        }
        breakpoints.push(HardwareBreakpoint {
            address,
            length: length.to_le_bytes()[0],
            access,
        });
        address = address.wrapping_add(length);
        rest = rest.saturating_sub(length);
    }
    breakpoints
}

#[cfg(test)]
mod tests {
    use super::*;

    fn watched(address: u64, length: u64) -> Vec<(u64, u8)> {
        let location = Location {
            kind: Kind::Write,
            address,
            length,
        };
        let breakpoints = hardware_for(location).into_iter();
        breakpoints
            .map(|breakpoint| (breakpoint.address, breakpoint.length))
            .collect()
    }

    #[test]
    fn a_watchpoint_consists_of_aligned_parts() {
        assert_eq!(watched(0x1000, 8), [(0x1000, 8)]);
        assert_eq!(watched(0x1004, 8), [(0x1004, 4), (0x1008, 4)]);
        assert_eq!(watched(0x1001, 4), [(0x1001, 1), (0x1002, 2), (0x1004, 1)]);
        assert_eq!(watched(0x1000, 1 << 40).len(), 32);
    }

    #[test]
    fn shared_and_separate_registers_are_counted() {
        let hardware = |access| HardwareBreakpoint {
            address: 0,
            length: 1,
            access,
        };
        let mixed = [
            hardware(Access::Execute),
            hardware(Access::Write),
            hardware(Access::Read),
        ];
        assert!(HardwareSlots::Shared(3).are_sufficient_for(&mixed));
        assert!(!HardwareSlots::Shared(2).are_sufficient_for(&mixed));
        let separate = |breakpoints, watchpoints| HardwareSlots::Separate {
            breakpoints,
            watchpoints,
        };
        assert!(separate(1, 2).are_sufficient_for(&mixed));
        assert!(!separate(6, 1).are_sufficient_for(&mixed));
        assert!(!separate(0, 4).are_sufficient_for(&mixed));
    }
}
