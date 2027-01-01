//! Commands of a debugger with the syntax of the protocol, because a fuzzer almost never discovers
//! the long names.

use std::fmt::Write as _;

use arbitrary::Arbitrary;

/// Commands without arguments, and with some valid ones.
const FIXED: [&str; 14] = [
    "?",
    "g",
    "qAttached",
    "qC",
    "qfThreadInfo",
    "qsThreadInfo",
    "QStartNoAckMode",
    "vCont?",
    "qSupported:swbreak+;hwbreak+;vContSupported+",
    "qXfer:features:read:target.xml:0,ffb",
    "qThreadExtraInfo,2",
    "D",
    "k",
    "vKill;1",
];

/// Commands for the monitor.
const MONITOR: [&str; 3] = ["memory physical", "memory virtual", "help"];

/// A command of the debugger.
#[derive(Arbitrary, Clone, Copy, Debug)]
pub(super) enum Command<'data> {
    /// A command from the list.
    Fixed(u8),
    /// Selects a thread for the other commands.
    SelectThread(u8),
    /// Sets or removes a breakpoint.
    Breakpoint {
        /// Whether the debugger sets it.
        is_set: bool,
        /// The kind.
        kind: u8,
        /// The address.
        address: Address,
        /// The size.
        size: u8,
    },
    /// Continues or steps one thread, and continues or steps the other one.
    Run([(bool, u8); 2]),
    /// Reads memory.
    Read(Address, u16),
    /// Writes memory.
    Write(Address, &'data [u8]),
    /// Reads a register.
    ReadRegister(u8),
    /// Writes a register.
    WriteRegister(u8, u64, Width),
    /// Selects the addresses that commands use, or requests help.
    Monitor(u8),
    /// Translates an address.
    Translate(Address),
}

/// An address.
#[derive(Arbitrary, Clone, Copy, Debug)]
pub(super) enum Address {
    /// An address in the memory of the guest, or shortly after it.
    Low(u16),
    /// Any address.
    Any(u64),
}

/// The size of a register in a command.
#[derive(Arbitrary, Clone, Copy, Debug)]
pub(super) enum Width {
    /// 4 bytes.
    Narrow,
    /// 8 bytes.
    Normal,
    /// 16 bytes.
    Wide,
}

impl Address {
    /// Returns the number.
    fn number(self) -> u64 {
        match self {
            Self::Low(address) => address.into(),
            Self::Any(address) => address,
        }
    }
}

impl Command<'_> {
    /// Returns the body of the packet.
    pub(super) fn body(self) -> Vec<u8> {
        let pick = |from: &[&'static str], number: u8| from[usize::from(number) % from.len()];
        let text = match self {
            Self::Fixed(number) => pick(&FIXED, number).to_owned(),
            Self::SelectThread(thread) => format!("Hg{:x}", thread % 4),
            Self::Breakpoint {
                is_set,
                kind,
                address,
                size,
            } => {
                let (name, kind) = (if is_set { 'Z' } else { 'z' }, kind % 5);
                format!("{name}{kind},{:x},{:x}", address.number(), size % 17)
            }
            Self::Run(actions) => {
                let mut text = "vCont".to_owned();
                for (is_step, thread) in actions {
                    let action = if is_step { 's' } else { 'c' };
                    write!(text, ";{action}:{:x}", thread % 4).unwrap();
                }
                text
            }
            Self::Read(address, size) => format!("m{:x},{size:x}", address.number()),
            Self::Write(address, bytes) => {
                let bytes_as_text = hexadecimal(bytes);
                let address = address.number();
                format!("M{address:x},{:x}:{bytes_as_text}", bytes.len())
            }
            Self::ReadRegister(number) => format!("p{number:x}"),
            Self::WriteRegister(number, value, width) => {
                let size = match width {
                    Width::Narrow => 4,
                    Width::Normal => 8,
                    Width::Wide => 16,
                };
                let value = u128::from(value).to_le_bytes();
                format!("P{number:x}={}", hexadecimal(&value[..size]))
            }
            Self::Monitor(number) => {
                format!("qRcmd,{}", hexadecimal(pick(&MONITOR, number).as_bytes()))
            }
            Self::Translate(address) => {
                let text = format!("translate {:x}", address.number());
                format!("qRcmd,{}", hexadecimal(text.as_bytes()))
            }
        };
        text.into_bytes()
    }
}

/// Returns bytes as hexadecimal digits.
fn hexadecimal(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut text, byte| {
        write!(text, "{byte:02x}").unwrap();
        text
    })
}
