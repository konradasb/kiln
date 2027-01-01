//! The session of a debugger, with arbitrary commands, traps, registers and memory.
//!
//! The page tables are in the arbitrary memory, and arbitrary system registers refer to them.

mod command;

use std::cell::RefCell;

use arbitrary::Arbitrary;
use kiln_debugger::{
    Architecture, Guest, GuestError, HardwareSlots, Registers, Request, Session, Stop, Trap,
};
use kiln_units::GuestAddress;

use crate::input;
use command::Command;

/// The size of the guest memory.
const MEMORY_SIZE: usize = 64 << 10;

/// The number of vCPUs.
const VCPU_COUNT: usize = 2;

/// The maximum output between two reads by the debugger. It consists of the limit from which on
/// the session processes no more commands, and the reply to one command.
const MAX_OUTPUT: usize = 512 << 10;

/// The input of the target.
#[derive(Arbitrary, Debug)]
struct Input<'data> {
    /// Whether the guest is an aarch64 guest.
    is_aarch64: bool,
    /// The values of the registers.
    registers: [u64; 8],
    /// The steps.
    steps: Vec<Step<'data>>,
    /// The start of the memory.
    memory: &'data [u8],
}

/// One step of the session.
#[derive(Arbitrary, Debug)]
enum Step<'data> {
    /// The debugger sends bytes.
    Bytes(&'data [u8]),
    /// The debugger sends a packet with a correct checksum.
    Packet(&'data [u8]),
    /// The debugger sends a command with the syntax of the protocol.
    Command(Command<'data>),
    /// The debugger reads all output.
    Read,
    /// The guest stops with these traps.
    Stop(u8, Vec<(bool, u32, u64)>),
}

/// A guest with arbitrary contents.
struct ArbitraryGuest {
    /// The architecture.
    architecture: Architecture,
    /// The registers of each vCPU.
    registers: Vec<Registers>,
    /// The memory, from the address 0 on.
    memory: RefCell<Vec<u8>>,
}

impl ArbitraryGuest {
    /// Returns a guest whose registers repeat these values.
    fn new(input: &Input<'_>) -> Self {
        let architecture = if input.is_aarch64 {
            Architecture::Aarch64
        } else {
            Architecture::X86_64
        };
        let mut values = input.registers.iter().copied().cycle();
        let registers = (0..VCPU_COUNT).map(|_| {
            // A register can be missing, like those of AVX on an older processor.
            let read = |_| {
                let value = values.next().ok_or(())?;
                Ok::<_, ()>((value != u64::MAX).then_some(value.into()))
            };
            Registers::read(architecture, read).unwrap()
        });
        let registers = registers.collect();
        let mut memory = input.memory.to_vec();
        memory.resize(MEMORY_SIZE, 0);
        Self {
            architecture,
            registers,
            memory: RefCell::new(memory),
        }
    }

    /// Calls a function with a range of the memory.
    fn access(
        &self,
        address: GuestAddress,
        size: usize,
        access: impl FnOnce(&mut [u8]),
    ) -> Result<(), GuestError> {
        let start = usize::try_from(address.as_u64()).map_err(|_| GuestError::NoMemory)?;
        let end = start.checked_add(size).ok_or(GuestError::NoMemory)?;
        let mut memory = self.memory.borrow_mut();
        access(memory.get_mut(start..end).ok_or(GuestError::NoMemory)?);
        Ok(())
    }
}

impl Guest for ArbitraryGuest {
    fn architecture(&self) -> Architecture {
        self.architecture
    }

    fn vcpus(&self) -> Vec<usize> {
        (0..self.registers.len()).collect()
    }

    fn registers(&mut self, vcpu: usize) -> Result<Registers, GuestError> {
        self.registers.get(vcpu).cloned().ok_or(GuestError::Refused)
    }

    fn set_registers(&mut self, vcpu: usize, registers: &Registers) -> Result<(), GuestError> {
        let place = self.registers.get_mut(vcpu).ok_or(GuestError::Refused)?;
        place.clone_from(registers);
        Ok(())
    }

    fn read_memory(&self, address: GuestAddress, bytes: &mut [u8]) -> Result<(), GuestError> {
        self.access(address, bytes.len(), |memory| bytes.copy_from_slice(memory))
    }

    fn write_memory(&self, address: GuestAddress, bytes: &[u8]) -> Result<(), GuestError> {
        self.access(address, bytes.len(), |memory| memory.copy_from_slice(bytes))
    }

    fn hardware_slots(&mut self) -> HardwareSlots {
        match self.architecture {
            Architecture::X86_64 => HardwareSlots::Shared(4),
            Architecture::Aarch64 => HardwareSlots::Separate {
                breakpoints: 6,
                watchpoints: 4,
            },
        }
    }
}

/// Runs a session with arbitrary steps.
pub fn debugger(data: &[u8]) {
    let Some(input) = input::<Input<'_>>(data) else {
        return;
    };
    let mut guest = ArbitraryGuest::new(&input);
    let mut session = Session::new(&mut guest);
    for step in &input.steps {
        match step {
            Step::Bytes(bytes) => session.receive(bytes),
            Step::Packet(body) => session.receive(&packet(body)),
            Step::Command(command) => session.receive(&packet(&command.body())),
            Step::Read => session.sent(session.output().len()),
            Step::Stop(stop, traps) => {
                let traps = traps_of(guest.architecture, traps);
                let request = session.stopped(&mut guest, stop_of(*stop), &traps);
                assert!(request.is_none_or(|request| matches!(request, Request::Run { .. })));
            }
        }
        while let Ok(Some(request)) = session.next_request(&mut guest) {
            match request {
                Request::Run { vcpus, hardware } => {
                    assert!(!vcpus.is_empty() && session.is_running());
                    assert!(vcpus.iter().all(|run| run.vcpu < VCPU_COUNT));
                    assert!(hardware.len() <= 10);
                }
                Request::Pause => assert!(session.is_running()),
                Request::Detach => {
                    let exceptions = session.detach(&mut guest, None);
                    assert!(exceptions.keys().all(|vcpu| *vcpu < VCPU_COUNT));
                    return;
                }
                Request::Kill => return,
            }
        }
        assert!(session.output().len() <= MAX_OUTPUT);
    }
}

/// Returns a packet with a correct checksum.
fn packet(body: &[u8]) -> Vec<u8> {
    let sum = body.iter().fold(0_u8, |sum, byte| sum.wrapping_add(*byte));
    [b"$", body, format!("#{sum:02x}").as_bytes()].concat()
}

/// Returns the reason of a stop.
fn stop_of(number: u8) -> Stop {
    match number % 4 {
        0 => Stop::Trap,
        1 => Stop::Pause,
        2 => Stop::Panic,
        _ => Stop::Reboot,
    }
}

/// Returns at most one trap for each vCPU.
fn traps_of(architecture: Architecture, traps: &[(bool, u32, u64)]) -> Vec<(usize, Trap)> {
    let mut traps: Vec<_> = traps
        .iter()
        .map(|(is_second, number, value)| {
            let trap = match architecture {
                Architecture::X86_64 => Trap::X86_64 {
                    exception: *number,
                    dr6: *value,
                },
                Architecture::Aarch64 => Trap::Aarch64 {
                    syndrome: *number,
                    address: *value,
                },
            };
            (usize::from(*is_second), trap)
        })
        .collect();
    traps.sort_by_key(|(vcpu, _)| *vcpu);
    traps.dedup_by_key(|(vcpu, _)| *vcpu);
    traps
}

#[cfg(test)]
mod tests {
    use super::command::Address;
    use super::*;

    /// Detects commands with an invalid syntax.
    #[test]
    fn the_session_understands_the_commands() {
        let input = Input {
            is_aarch64: false,
            registers: [0; 8],
            steps: Vec::new(),
            memory: &[],
        };
        let mut guest = ArbitraryGuest::new(&input);
        let mut session = Session::new(&mut guest);
        let commands = [
            Command::Monitor(0),
            Command::Breakpoint {
                is_set: true,
                kind: 1,
                address: Address::Low(0x1000),
                size: 1,
            },
            Command::Write(Address::Low(8), b"ab"),
            Command::Read(Address::Low(8), 2),
        ];
        let mut output = Vec::new();
        for command in commands {
            session.receive(&packet(&command.body()));
            assert!(matches!(session.next_request(&mut guest), Ok(None)));
            output.extend_from_slice(session.output());
            session.sent(session.output().len());
            session.receive(b"+");
        }
        let output = String::from_utf8(output).unwrap();
        assert!(output.ends_with("+$OK#9a+$OK#9a+$6162#cf"), "{output}");
        let run = Command::Run([(true, 1), (false, 2)]);
        session.receive(&packet(&run.body()));
        let request = session.next_request(&mut guest);
        assert!(matches!(request, Ok(Some(Request::Run { .. }))));
    }
}
