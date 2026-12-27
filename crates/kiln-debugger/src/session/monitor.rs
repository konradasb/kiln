//! Commands that a person enters with `monitor` in GDB.

use super::{Addressing, Session};
use crate::Guest;
use crate::hexadecimal::{self, encode};

/// The help text.
const HELP: &str = "\
monitor memory physical  use physical addresses for memory commands
monitor memory virtual   use virtual addresses, which is the default
monitor translate ADDRESS  translate a virtual address of the selected vCPU
";

impl Session {
    /// Executes a command, and returns the encoded output.
    pub(super) fn monitor(&mut self, text: &str, guest: &mut dyn Guest) -> Vec<u8> {
        let words: Vec<_> = text.split_whitespace().collect();
        let output = match words[..] {
            ["memory", "physical"] => {
                self.addressing = Addressing::Physical;
                "memory commands use physical addresses\n".to_owned()
            }
            ["memory", "virtual"] => {
                self.addressing = Addressing::Virtual;
                "memory commands use virtual addresses\n".to_owned()
            }
            ["translate", address] => self.translate(address, guest),
            _ => HELP.to_owned(),
        };
        encode(output.as_bytes())
    }

    /// Returns the translation of an address for a person.
    fn translate(&mut self, address: &str, guest: &mut dyn Guest) -> String {
        let digits = address.strip_prefix("0x").unwrap_or(address);
        let Some(address) = hexadecimal::number(digits.as_bytes()) else {
            return format!("invalid address: {address}\n");
        };
        let mut guest = Self::stopped_guest(&mut self.registers, guest);
        match guest.translate(self.selected, address) {
            Some(translation) => {
                let physical = translation.address.as_u64();
                format!("{address:#x} is at the physical address {physical:#x}\n")
            }
            None => format!("{address:#x} is not mapped\n"),
        }
    }
}
