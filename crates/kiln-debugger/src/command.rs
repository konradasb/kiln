//! The commands of the debugger.

use crate::hexadecimal::{decode, number};

/// A command.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Command {
    /// Exchange the optional features. Contains those of the debugger.
    Features(Vec<String>),
    /// Turn off the acknowledgements.
    StopAcknowledging,
    /// Report why the guest has stopped.
    StopReason,
    /// Report whether the debugger has attached to an existing guest.
    IsAttached,
    /// Report the selected thread.
    CurrentThread,
    /// List all threads.
    Threads,
    /// Continue the list of threads.
    MoreThreads,
    /// Describe a thread for a person.
    DescribeThread(Thread),
    /// Check that a thread exists.
    CheckThread(Thread),
    /// Select the thread for the commands with registers and memory.
    SelectThread(Thread),
    /// Select the thread for [`Self::Step`].
    SelectStep,
    /// Return a part of the description of the registers.
    Description {
        /// The first byte.
        offset: usize,
        /// The maximum size.
        length: usize,
    },
    /// Return all registers.
    ReadRegisters,
    /// Change all registers.
    WriteRegisters(Vec<u8>),
    /// Return the register with this number.
    ReadRegister(usize),
    /// Change the register with this number.
    WriteRegister(usize, Vec<u8>),
    /// Return memory.
    ReadMemory {
        /// The address of the first byte.
        address: u64,
        /// The size.
        length: usize,
    },
    /// Change memory.
    WriteMemory {
        /// The address of the first byte.
        address: u64,
        /// The new contents.
        bytes: Vec<u8>,
    },
    /// Set a breakpoint.
    SetBreakpoint(Location),
    /// Remove a breakpoint.
    RemoveBreakpoint(Location),
    /// List the supported kinds of motion.
    Motions,
    /// Let threads run. The first action that matches a thread applies to it.
    Run(Vec<(Action, Thread)>),
    /// Let the selected thread execute an instruction, and all others run.
    Step,
    /// End the session, and let the guest run.
    Detach,
    /// Stop the VM without a reply.
    Kill,
    /// Stop the VM.
    KillWithReply,
    /// Execute a command of a person, which GDB calls `monitor`.
    Monitor(String),
    /// A command that Kiln does not support. The debugger expects this for many commands.
    Unknown,
    /// A supported command with invalid arguments.
    Malformed,
}

/// A selection of threads. A thread is a vCPU, and its number is that of the vCPU plus one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Thread {
    /// All threads.
    All,
    /// Any thread.
    Any,
    /// The thread of a vCPU.
    Vcpu(usize),
}

/// What a thread does.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Action {
    /// It runs.
    Continue,
    /// It executes one instruction.
    Step,
}

/// A breakpoint, as the debugger identifies it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Location {
    /// The kind.
    pub(crate) kind: Kind,
    /// The virtual address.
    pub(crate) address: u64,
    /// The size of the memory for a watchpoint, and of the instruction for a breakpoint.
    pub(crate) length: u64,
}

/// The kind of a breakpoint.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Kind {
    /// An instruction in memory.
    Software,
    /// An execution breakpoint of the processor.
    Hardware,
    /// A watchpoint for writes.
    Write,
    /// A watchpoint for reads.
    Read,
    /// A watchpoint for all accesses.
    Access,
}

impl Command {
    /// Interprets the body of a packet.
    pub(crate) fn parse(body: &[u8]) -> Self {
        let Some((first, arguments)) = body.split_first() else {
            return Self::Unknown;
        };
        let command = match first {
            b'?' => Some(Self::StopReason),
            b'g' => Some(Self::ReadRegisters),
            b'G' => Some(Self::WriteRegisters(arguments.to_vec())),
            b'p' => size(arguments).map(Self::ReadRegister),
            b'P' => write_register(arguments),
            b'm' => read_memory(arguments),
            b'M' => write_memory(arguments, decode),
            b'X' => write_memory(arguments, |bytes| Some(bytes.to_vec())),
            b'Z' => Location::parse(arguments).map(Self::SetBreakpoint),
            b'z' => Location::parse(arguments).map(Self::RemoveBreakpoint),
            b'H' => select_thread(arguments),
            b'T' => Thread::parse(arguments).map(Self::CheckThread),
            b'c' | b'C' => Some(Self::Run(vec![(Action::Continue, Thread::All)])),
            b's' | b'S' => Some(Self::Step),
            b'D' => Some(Self::Detach),
            b'k' => Some(Self::Kill),
            b'q' | b'Q' | b'v' => return Self::parse_named(body),
            _ => return Self::Unknown,
        };
        command.unwrap_or(Self::Malformed)
    }

    /// Interprets a command with a long name.
    fn parse_named(body: &[u8]) -> Self {
        match body {
            b"qAttached" => return Self::IsAttached,
            b"qC" => return Self::CurrentThread,
            b"qfThreadInfo" => return Self::Threads,
            b"qsThreadInfo" => return Self::MoreThreads,
            b"QStartNoAckMode" => return Self::StopAcknowledging,
            b"vCont?" => return Self::Motions,
            _ => {}
        }
        let command = if let Some(features) = body.strip_prefix(b"qSupported") {
            Some(Self::Features(features_of(features)))
        } else if let Some(thread) = body.strip_prefix(b"qThreadExtraInfo,") {
            Thread::parse(thread).map(Self::DescribeThread)
        } else if let Some(range) = body.strip_prefix(b"qXfer:features:read:target.xml:") {
            pair(range).and_then(|(offset, length)| {
                Some(Self::Description {
                    offset: size(offset)?,
                    length: size(length)?,
                })
            })
        } else if let Some(text) = body.strip_prefix(b"qRcmd,") {
            let text = decode(text);
            text.map(|text| Self::Monitor(String::from_utf8_lossy(&text).into_owned()))
        } else if let Some(actions) = body.strip_prefix(b"vCont;") {
            actions
                .split(|byte| *byte == b';')
                .map(action)
                .collect::<Option<_>>()
                .map(Self::Run)
        } else if body.starts_with(b"vKill") {
            Some(Self::KillWithReply)
        } else {
            return Self::Unknown;
        };
        command.unwrap_or(Self::Malformed)
    }
}

impl Thread {
    /// Returns the selection of a text.
    fn parse(text: &[u8]) -> Option<Self> {
        if text == b"-1" {
            return Some(Self::All);
        }
        Some(match size(text)?.checked_sub(1) {
            Some(vcpu) => Self::Vcpu(vcpu),
            None => Self::Any,
        })
    }

    /// Returns whether the selection contains a vCPU.
    pub(crate) fn contains(self, vcpu: usize) -> bool {
        match self {
            Self::All | Self::Any => true,
            Self::Vcpu(selected) => selected == vcpu,
        }
    }
}

impl Location {
    /// Returns the location in the text `KIND,ADDRESS,LENGTH`. Conditions can follow. Kiln does not
    /// support them, and the debugger does not depend on it.
    fn parse(text: &[u8]) -> Option<Self> {
        let text = text.split(|byte| *byte == b';').next()?;
        let (kind, rest) = pair(text)?;
        let (address, length) = pair(rest)?;
        let kind = match kind {
            b"0" => Kind::Software,
            b"1" => Kind::Hardware,
            b"2" => Kind::Write,
            b"3" => Kind::Read,
            b"4" => Kind::Access,
            _ => return None,
        };
        Some(Self {
            kind,
            address: number(address)?,
            length: number(length)?,
        })
    }
}

/// Returns the names of the features that a debugger supports.
fn features_of(text: &[u8]) -> Vec<String> {
    let features = text.split(|byte| matches!(byte, b':' | b';'));
    features
        .filter_map(|feature| feature.strip_suffix(b"+"))
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .collect()
}

/// Returns the command that selects a thread for other commands.
fn select_thread(text: &[u8]) -> Option<Command> {
    match text.split_first()? {
        (b'g', thread) => Thread::parse(thread).map(Command::SelectThread),
        (b'c', _) => Some(Command::SelectStep),
        _ => None,
    }
}

/// Returns an action with its threads. Debuggers can pass a signal, which a guest cannot receive.
fn action(text: &[u8]) -> Option<(Action, Thread)> {
    let mut parts = text.splitn(2, |byte| *byte == b':');
    let action = match parts.next()?.first()? {
        b'c' | b'C' => Action::Continue,
        b's' | b'S' => Action::Step,
        _ => return None,
    };
    let thread = parts.next().map_or(Some(Thread::All), Thread::parse)?;
    Some((action, thread))
}

/// Returns the change of a register in the text `NUMBER=VALUE`.
fn write_register(text: &[u8]) -> Option<Command> {
    let equals = text.iter().position(|byte| *byte == b'=')?;
    let (register, value) = text.split_at_checked(equals)?;
    let value = value.strip_prefix(b"=")?;
    Some(Command::WriteRegister(size(register)?, value.to_vec()))
}

/// Returns the read of memory in the text `ADDRESS,LENGTH`.
fn read_memory(text: &[u8]) -> Option<Command> {
    let (address, length) = pair(text)?;
    Some(Command::ReadMemory {
        address: number(address)?,
        length: size(length)?,
    })
}

/// Returns the write to memory in the text `ADDRESS,LENGTH:BYTES`.
fn write_memory(text: &[u8], decode: impl Fn(&[u8]) -> Option<Vec<u8>>) -> Option<Command> {
    let colon = text.iter().position(|byte| *byte == b':')?;
    let (range, bytes) = text.split_at_checked(colon)?;
    let (address, length) = pair(range)?;
    let bytes = decode(bytes.strip_prefix(b":")?)?;
    (bytes.len() == size(length)?).then_some(Command::WriteMemory {
        address: number(address)?,
        bytes,
    })
}

/// Returns the texts before and after the first comma.
fn pair(text: &[u8]) -> Option<(&[u8], &[u8])> {
    let comma = text.iter().position(|byte| *byte == b',')?;
    let (first, second) = text.split_at_checked(comma)?;
    Some((first, second.strip_prefix(b",")?))
}

/// Returns a number as a size.
fn size(text: &[u8]) -> Option<usize> {
    usize::try_from(number(text)?).ok()
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn commands_of_gdb_are_understood() {
        let breakpoint = Location {
            kind: Kind::Software,
            address: 0xffff_ffff_8100_0000,
            length: 1,
        };
        for (body, expected) in [
            (&b"?"[..], Command::StopReason),
            (b"Hg0", Command::SelectThread(Thread::Any)),
            (b"Hc-1", Command::SelectStep),
            (b"T2", Command::CheckThread(Thread::Vcpu(1))),
            (b"p10", Command::ReadRegister(16)),
            (b"P1=00ff", Command::WriteRegister(1, b"00ff".to_vec())),
            (
                b"mffff,8",
                Command::ReadMemory {
                    address: 0xffff,
                    length: 8,
                },
            ),
            (
                b"M10,2:a5b6",
                Command::WriteMemory {
                    address: 16,
                    bytes: vec![0xa5, 0xb6],
                },
            ),
            (
                b"X10,2:,:",
                Command::WriteMemory {
                    address: 16,
                    bytes: b",:".to_vec(),
                },
            ),
            (
                b"X0,0:",
                Command::WriteMemory {
                    address: 0,
                    bytes: vec![],
                },
            ),
            (b"Z0,ffffffff81000000,1", Command::SetBreakpoint(breakpoint)),
            (
                b"z0,ffffffff81000000,1;X",
                Command::RemoveBreakpoint(breakpoint),
            ),
            (
                b"vCont;c",
                Command::Run(vec![(Action::Continue, Thread::All)]),
            ),
            (
                b"vCont;s:2;C05",
                Command::Run(vec![
                    (Action::Step, Thread::Vcpu(1)),
                    (Action::Continue, Thread::All),
                ]),
            ),
            (
                b"qSupported:swbreak+;xmlRegisters=i386",
                Command::Features(vec!["swbreak".into()]),
            ),
            (
                b"qXfer:features:read:target.xml:ffb,ffb",
                Command::Description {
                    offset: 0xffb,
                    length: 0xffb,
                },
            ),
            (b"qRcmd,68656c70", Command::Monitor("help".into())),
            (b"vCont?", Command::Motions),
            (b"T-1", Command::CheckThread(Thread::All)),
            (b"vKill;1", Command::KillWithReply),
            (b"vMustReplyEmpty", Command::Unknown),
            (b"", Command::Unknown),
        ] {
            assert_eq!(
                Command::parse(body),
                expected,
                "{}",
                String::from_utf8_lossy(body)
            );
        }
    }

    #[test]
    fn wrong_arguments_are_malformed() {
        for body in [
            &b"m"[..],
            b"m1",
            b"mx,1",
            b"M0,2:a5",
            b"M0,1:zz",
            b"X0,2:a",
            b"Z9,0,1",
            b"Z0,0",
            b"P=1",
            b"p",
            b"H",
            b"T",
            b"vCont;",
            b"vCont;x",
            b"vCont;c;",
            b"qRcmd,0",
        ] {
            let text = String::from_utf8_lossy(body);
            assert_eq!(Command::parse(body), Command::Malformed, "{text}");
        }
    }

    proptest! {
        #[test]
        fn every_text_is_accepted(first in "[?gGpPmMXZzHTcCsSDkqQv]", rest: Vec<u8>) {
            Command::parse(&[first.as_bytes(), &rest].concat());
        }

        #[test]
        fn every_action_is_accepted(rest in "[csCSr0-9a-f:;,.-]{0,30}") {
            Command::parse(format!("vCont;{rest}").as_bytes());
        }
    }
}
