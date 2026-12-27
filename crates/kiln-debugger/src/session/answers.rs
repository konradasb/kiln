//! Replies to the commands of the debugger.

use kiln_units::GuestAddress;

use super::{Acknowledgement, Addressing, DebuggerFeatures, Request, Session, State};
use crate::command::{Action, Command, Thread};
use crate::hexadecimal::encode;
use crate::packet::MAX_PACKET_SIZE;
use crate::target_description::target_description;
use crate::{Guest, GuestError};

/// The maximum size of memory in one reply, as two digits per byte.
const MAX_READ_SIZE: usize = (MAX_PACKET_SIZE - 16) / 2;

impl Session {
    /// Executes a command, and sends the reply. Returns a request if the VMM must do something.
    pub(super) fn execute(&mut self, command: Command, guest: &mut dyn Guest) -> Option<Request> {
        if self.is_running() {
            // A debugger may only interrupt a running guest.
            self.send(b"E01");
            return None;
        }
        match command {
            Command::Run(actions) => return self.run(&actions, guest),
            Command::Step => {
                let selected = Thread::Vcpu(self.selected);
                let actions = [(Action::Step, selected), (Action::Continue, Thread::All)];
                return self.run(&actions, guest);
            }
            Command::Detach => {
                self.send(b"OK");
                self.state = State::Ended;
                return Some(Request::Detach);
            }
            Command::Kill | Command::KillWithReply => {
                if command == Command::KillWithReply {
                    self.send(b"OK");
                }
                self.state = State::Ended;
                return Some(Request::Kill);
            }
            _ => {}
        }
        match self.answer(command, guest) {
            Ok(reply) => self.send(&reply),
            // An empty reply means that the command is not supported.
            Err(GuestError::NotSupported) => self.send(b""),
            Err(error) if self.features.error_messages => {
                self.send(format!("E.{error}").as_bytes());
            }
            Err(error) => self.send(error_number(error)),
        }
        None
    }

    /// Returns the reply to a command that does not affect the whole VM.
    fn answer(&mut self, command: Command, guest: &mut dyn Guest) -> Result<Vec<u8>, GuestError> {
        match command {
            Command::Features(features) => return Ok(self.exchange_features(&features)),
            Command::StopAcknowledging => self.acknowledgement = Acknowledgement::Off,
            Command::StopReason => return Ok(self.last_stop.clone()),
            Command::IsAttached => return Ok(b"1".to_vec()),
            Command::CurrentThread => return Ok(format!("QC{}", thread(self.selected)).into()),
            Command::Threads => {
                let threads: Vec<_> = guest.vcpus().into_iter().map(thread).collect();
                return Ok(format!("m{}", threads.join(",")).into());
            }
            Command::MoreThreads => return Ok(b"l".to_vec()),
            Command::DescribeThread(Thread::Vcpu(vcpu)) => {
                return Ok(encode(format!("vCPU {vcpu}").as_bytes()));
            }
            Command::CheckThread(Thread::Vcpu(vcpu)) => check_vcpu(guest, vcpu)?,
            Command::SelectThread(selection) => {
                if let Thread::Vcpu(vcpu) = selection {
                    check_vcpu(guest, vcpu)?;
                    self.selected = vcpu;
                }
            }
            Command::SelectStep => {}
            Command::Description { offset, length } => {
                return Ok(self.description(offset, length));
            }
            Command::Motions => return Ok(b"vCont;c;C;s;S".to_vec()),
            Command::Monitor(text) => return Ok(self.monitor(&text, guest)),
            Command::ReadRegisters => {
                let mut guest = Self::stopped_guest(&mut self.registers, guest);
                return Ok(guest.registers(self.selected)?.encode_all());
            }
            Command::ReadRegister(number) => {
                let mut guest = Self::stopped_guest(&mut self.registers, guest);
                let registers = guest.registers(self.selected)?;
                return registers.encode(number).ok_or(GuestError::Invalid);
            }
            Command::ReadMemory { address, length } => {
                return Ok(encode(&self.read_memory(address, length, guest)?));
            }
            Command::WriteRegisters(_)
            | Command::WriteRegister(..)
            | Command::WriteMemory { .. }
            | Command::SetBreakpoint(_)
            | Command::RemoveBreakpoint(_) => self.change(command, guest)?,
            Command::Malformed | Command::DescribeThread(_) | Command::CheckThread(_) => {
                return Err(GuestError::Invalid);
            }
            Command::Run(_)
            | Command::Step
            | Command::Detach
            | Command::Kill
            | Command::KillWithReply
            | Command::Unknown => return Err(GuestError::NotSupported),
        }
        Ok(b"OK".to_vec())
    }

    /// Executes a command that changes the guest or the breakpoints.
    fn change(&mut self, command: Command, guest: &mut dyn Guest) -> Result<(), GuestError> {
        let mut guest = Self::stopped_guest(&mut self.registers, guest);
        match command {
            Command::WriteRegisters(values) => {
                let mut registers = guest.registers(self.selected)?;
                registers.decode_all(&values)?;
                guest.set_registers(self.selected, &registers)
            }
            Command::WriteRegister(number, value) => {
                let mut registers = guest.registers(self.selected)?;
                registers.decode(number, &value)?;
                guest.set_registers(self.selected, &registers)
            }
            Command::WriteMemory { address, mut bytes } => match self.addressing {
                Addressing::Virtual => guest.write(self.selected, address, &mut bytes),
                Addressing::Physical => guest
                    .guest()
                    .write_memory(GuestAddress::new(address), &bytes),
            },
            Command::SetBreakpoint(location) => {
                self.breakpoints.set(location, &mut guest, self.selected)
            }
            Command::RemoveBreakpoint(location) => {
                self.breakpoints.remove(location);
                Ok(())
            }
            _ => Err(GuestError::NotSupported),
        }
    }

    /// Reads memory for the debugger, up to the size of a packet.
    fn read_memory(
        &mut self,
        address: u64,
        length: usize,
        guest: &mut dyn Guest,
    ) -> Result<Vec<u8>, GuestError> {
        let length = length.min(MAX_READ_SIZE);
        match self.addressing {
            Addressing::Virtual => {
                let mut guest = Self::stopped_guest(&mut self.registers, guest);
                guest.read(self.selected, address, length)
            }
            Addressing::Physical => {
                let mut bytes = vec![0; length];
                guest.read_memory(GuestAddress::new(address), &mut bytes)?;
                Ok(bytes)
            }
        }
    }

    /// Stores the features of the debugger, and returns those of the session.
    fn exchange_features(&mut self, features: &[String]) -> Vec<u8> {
        let has = |name: &str| features.iter().any(|feature| feature == name);
        self.features = DebuggerFeatures {
            software_breakpoints: has("swbreak"),
            hardware_breakpoints: has("hwbreak"),
            error_messages: has("error-message"),
        };
        let reply = format!(
            "PacketSize={MAX_PACKET_SIZE:x};QStartNoAckMode+;vContSupported+;\
             qXfer:features:read+;swbreak+;hwbreak+"
        );
        reply.into()
    }

    /// Returns a part of the description of the registers. The first byte says whether more
    /// follows.
    fn description(&self, offset: usize, length: usize) -> Vec<u8> {
        let document = target_description(self.architecture);
        let rest = document.as_bytes().get(offset..).unwrap_or_default();
        let length = length.min(MAX_READ_SIZE);
        match rest.get(..length) {
            Some(part) if part.len() < rest.len() => [b"m", part].concat(),
            _ => [b"l", rest].concat(),
        }
    }
}

/// Returns the number of the thread of a vCPU.
pub(super) fn thread(vcpu: usize) -> String {
    format!("{:x}", vcpu.saturating_add(1))
}

/// Checks that a vCPU exists and is in use.
fn check_vcpu(guest: &dyn Guest, vcpu: usize) -> Result<(), GuestError> {
    let exists = guest.vcpus().contains(&vcpu);
    exists.then_some(()).ok_or(GuestError::Invalid)
}

/// Returns the number of an error, for debuggers that do not understand messages.
fn error_number(error: GuestError) -> &'static [u8] {
    match error {
        // `EFAULT`, `EINVAL`, `ENOSPC` and `EIO` of Linux.
        GuestError::NoMemory => b"E0e",
        GuestError::Invalid => b"E16",
        GuestError::TooManyBreakpoints => b"E1c",
        GuestError::NotSupported | GuestError::Refused => b"E05",
    }
}
