//! Registers of a vCPU, in the order and the format of the debugger.
//!
//! Each architecture has a table of its registers. The table determines the description that the
//! debugger receives, the encoding of the values, and the names under which the VMM provides them,
//! so these cannot differ from each other.

mod aarch64;
mod x86_64;

use crate::GuestError;
use crate::hexadecimal::{self, encode};

/// The architecture of a guest.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Architecture {
    /// x86-64.
    X86_64,
    /// aarch64.
    Aarch64,
}

/// A group of registers with a name that debuggers know.
#[derive(Debug)]
pub(crate) struct Feature {
    /// The name.
    pub(crate) name: &'static str,
    /// XML definitions of the types that the registers use.
    pub(crate) types: &'static str,
    /// The registers.
    pub(crate) registers: &'static [Register],
}

/// A register.
#[derive(Debug)]
pub(crate) struct Register {
    /// The name.
    pub(crate) name: &'static str,
    /// The size in bytes.
    pub(crate) size: usize,
    /// The type in the description.
    pub(crate) kind: &'static str,
}

impl Register {
    /// Returns a register with 64 bits.
    const fn wide(name: &'static str) -> Self {
        Self::new(name, 8, "int64")
    }

    /// Returns a register with 32 bits.
    const fn narrow(name: &'static str) -> Self {
        Self::new(name, 4, "int32")
    }

    /// Returns a register with this size and type.
    const fn new(name: &'static str, size: usize, kind: &'static str) -> Self {
        Self { name, size, kind }
    }
}

impl Architecture {
    /// Returns the groups of registers.
    pub(crate) fn features(self) -> &'static [Feature] {
        match self {
            Self::X86_64 => x86_64::FEATURES,
            Self::Aarch64 => aarch64::FEATURES,
        }
    }

    /// Returns all registers, in the order of their numbers.
    fn registers(self) -> impl Iterator<Item = &'static Register> {
        self.features()
            .iter()
            .flat_map(|feature| feature.registers.iter())
    }

    /// Returns the name of the program counter.
    fn program_counter(self) -> &'static str {
        match self {
            Self::X86_64 => "rip",
            Self::Aarch64 => "pc",
        }
    }
}

/// The values of the registers of a vCPU.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Registers {
    /// The architecture.
    architecture: Architecture,
    /// The value of each register. The debugger shows a register without a value as unavailable.
    values: Vec<Option<u128>>,
}

impl Registers {
    /// Reads the registers. `read` returns the value of the register with a name, or `None` if the
    /// vCPU does not have it.
    ///
    /// # Errors
    ///
    /// Fails if `read` does.
    pub fn read<E>(
        architecture: Architecture,
        mut read: impl FnMut(&'static str) -> Result<Option<u128>, E>,
    ) -> Result<Self, E> {
        let values = architecture.registers().map(|register| read(register.name));
        Ok(Self {
            architecture,
            values: values.collect::<Result<_, _>>()?,
        })
    }

    /// Returns the architecture.
    pub(crate) fn architecture(&self) -> Architecture {
        self.architecture
    }

    /// Returns the value of a register, or zero if there is no register with this name. The value
    /// of a larger register is truncated to 64 bits.
    #[must_use]
    pub fn value(&self, name: &str) -> u64 {
        let mut registers = self.architecture.registers().zip(&self.values);
        let register = registers.find(|(register, _)| register.name == name);
        let value = register.and_then(|(_, value)| *value).unwrap_or(0);
        u64::try_from(value & u128::from(u64::MAX)).unwrap_or(0)
    }

    /// Changes the value of a register, if it exists.
    pub fn set_value(&mut self, name: &str, value: u64) {
        let mut registers = self.architecture.registers().zip(&mut self.values);
        if let Some((_, old)) = registers.find(|(register, _)| register.name == name) {
            *old = Some(value.into());
        }
    }

    /// Returns the address of the next instruction.
    #[must_use]
    pub fn program_counter(&self) -> u64 {
        self.value(self.architecture.program_counter())
    }

    /// Changes the address of the next instruction.
    pub(crate) fn set_program_counter(&mut self, address: u64) {
        self.set_value(self.architecture.program_counter(), address);
    }

    /// Returns the names and the new values of all registers that differ from `old`.
    pub fn changes_since<'registers>(
        &'registers self,
        old: &'registers Self,
    ) -> impl Iterator<Item = (&'static str, u128)> + 'registers {
        let registers = self.architecture.registers().zip(&self.values);
        let changes = registers.zip(&old.values);
        changes
            .filter(|((_, new), old)| new != old)
            .filter_map(|((register, new), _)| Some((register.name, (*new)?)))
    }

    /// Returns the text of the register with a number, or `None` if it does not exist.
    pub(crate) fn encode(&self, number: usize) -> Option<Vec<u8>> {
        let mut registers = self.architecture.registers().zip(&self.values);
        registers
            .nth(number)
            .map(|(register, value)| text(register, *value))
    }

    /// Returns the text of all registers.
    pub(crate) fn encode_all(&self) -> Vec<u8> {
        let registers = self.architecture.registers().zip(&self.values);
        registers
            .flat_map(|(register, value)| text(register, *value))
            .collect()
    }

    /// Changes the register with a number to the value of a text.
    pub(crate) fn decode(&mut self, number: usize, text: &[u8]) -> Result<(), GuestError> {
        let mut registers = self.architecture.registers().zip(&mut self.values);
        let (register, value) = registers.nth(number).ok_or(GuestError::Invalid)?;
        let new = value.and(value_of(register, text));
        *value = Some(new.ok_or(GuestError::Invalid)?);
        Ok(())
    }

    /// Changes all registers to the values of a text. The text may end early, and unavailable
    /// registers do not change.
    pub(crate) fn decode_all(&mut self, mut text: &[u8]) -> Result<(), GuestError> {
        for (register, value) in self.architecture.registers().zip(&mut self.values) {
            if text.is_empty() {
                return Ok(());
            }
            let length = register.size.saturating_mul(2);
            let (own, rest) = text.split_at_checked(length).ok_or(GuestError::Invalid)?;
            text = rest;
            if value.is_some() {
                *value = Some(value_of(register, own).ok_or(GuestError::Invalid)?);
            }
        }
        Ok(())
    }
}

/// Returns the text of a value: the bytes in the order of the memory.
fn text(register: &Register, value: Option<u128>) -> Vec<u8> {
    let Some(value) = value else {
        return vec![b'x'; register.size.saturating_mul(2)];
    };
    let bytes = value.to_le_bytes();
    encode(bytes.get(..register.size).unwrap_or(&bytes))
}

/// Returns the value of a text, or `None` if the text does not match the register.
fn value_of(register: &Register, text: &[u8]) -> Option<u128> {
    let given = hexadecimal::decode(text)?;
    if given.len() != register.size {
        return None;
    }
    let mut bytes = [0; 16];
    bytes.get_mut(..given.len())?.copy_from_slice(&given);
    Some(u128::from_le_bytes(bytes))
}

#[cfg(test)]
mod tests;
