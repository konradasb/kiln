//! The configuration space of a function of the host, as the guest sees it.
//!
//! Most registers are those of the function. `vfio-pci` in the host kernel already protects the
//! registers that affect the host. Kiln itself provides some bytes instead:
//!
//! - the BARs, because the guest has other addresses than the host;
//! - the control register of MSI-X and the whole capability of MSI, because Kiln delivers the
//!   interrupts;
//! - the power state, because the registers of a function in the state `D3hot` cannot be accessed.
//!   An access of the guest would end its VM;
//! - the links between the capabilities, to hide those that the guest cannot use.

mod capabilities;

use std::io;
use std::ops::Range;

use kiln_bus::BusRange;
use kiln_pci::{BAR_COUNT, BarRanges, BarWidth};

use crate::host_function::{HostFunction, Registers};
pub(crate) use capabilities::{InterruptPlace, MESSAGE_CONTROL, MsiPlace, MsixPlace};

/// The size of the configuration space of a conventional PCI function.
const CONVENTIONAL_SIZE: usize = 0x100;

/// The size of the configuration space of a PCI Express function.
const EXPRESS_SIZE: usize = 0x1000;

/// The offset of the command register.
pub(crate) const COMMAND: usize = 0x04;

/// The command bit that enables memory accesses to the BARs.
const COMMAND_MEMORY: u8 = 1 << 1;

/// The command bit that lets the function access memory by itself.
pub(crate) const COMMAND_BUS_MASTER: u8 = 1 << 2;

/// The offset of the header type.
const HEADER_TYPE: usize = 0x0e;

/// The bit of the header type for a device with several functions.
const SEVERAL_FUNCTIONS: u8 = 1 << 7;

/// The offset of the first BAR.
const BARS: usize = 0x10;

/// The offset of the address of the expansion ROM.
const EXPANSION_ROM: usize = 0x30;

/// The offset of the pointer to the first capability.
const FIRST_CAPABILITY: usize = 0x34;

/// The offset of the interrupt line, which only the guest uses.
const INTERRUPT_LINE: usize = 0x3c;

/// The offset of the interrupt pin.
const INTERRUPT_PIN: usize = 0x3d;

/// The size of the header.
const HEADER_SIZE: usize = 0x40;

/// The type bits of a BAR: an I/O BAR.
const BAR_IS_IO: u32 = 1 << 0;

/// The type bits of a memory BAR with 64 bits.
const BAR_IS_64_BIT: u32 = 0b0100;

/// The type bit of a memory BAR that can be prefetched.
const BAR_IS_PREFETCHABLE: u32 = 0b1000;

/// A BAR of the function.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Bar {
    /// The size, a power of two.
    pub(crate) size: u64,
    /// The width of the address.
    pub(crate) width: BarWidth,
    /// Whether the registers can be prefetched.
    is_prefetchable: bool,
}

/// The configuration space, as the guest sees it.
#[derive(Debug)]
pub(crate) struct GuestConfiguration {
    /// The bytes that Kiln provides, at their offsets.
    own: Vec<OwnByte>,
    /// The BARs. The second half of a 64-bit BAR has no entry.
    pub(crate) bars: [Option<Bar>; BAR_COUNT],
    /// The capability for interrupts.
    pub(crate) interrupts: Option<InterruptPlace>,
    /// The initial addresses of the BARs.
    pub(crate) initial_starts: Vec<u64>,
    /// Whether the function has an interrupt over a pin.
    pub(crate) has_pin: bool,
    /// Whether the guest has enabled its BARs.
    is_memory_enabled: bool,
}

/// A byte of the configuration space.
#[derive(Clone, Copy, Debug, Default)]
enum OwnByte {
    /// The function provides the byte.
    #[default]
    Host,
    /// Kiln provides the byte.
    Kiln {
        /// The value.
        value: u8,
        /// The bits that the guest can write.
        writable: u8,
    },
}

/// The reason why the configuration space cannot be offered to a guest.
#[derive(Debug)]
pub(crate) enum ConfigurationProblem {
    /// The function does not respond.
    Read(io::Error),
    /// The function is of a kind that Kiln does not support.
    Unsupported(&'static str),
}

impl From<io::Error> for ConfigurationProblem {
    fn from(error: io::Error) -> Self {
        Self::Read(error)
    }
}

impl GuestConfiguration {
    /// Reads the configuration space of a function, and determines the bytes that Kiln provides.
    /// `max_width` is the maximum width of a BAR, to which wider ones are reduced.
    pub(crate) fn new(
        host: &dyn HostFunction,
        max_width: BarWidth,
    ) -> Result<Self, ConfigurationProblem> {
        let size = host.area(Registers::Configuration)?.size;
        let size = usize::try_from(size).unwrap_or(0).min(EXPRESS_SIZE);
        if size < CONVENTIONAL_SIZE {
            let problem = "its configuration space is incomplete";
            return Err(ConfigurationProblem::Unsupported(problem));
        }
        let mut space = vec![0; size];
        // The kernel returns fewer bytes for a read across several registers.
        for (index, bytes) in space.chunks_mut(4).enumerate() {
            let offset = u64::try_from(index).unwrap_or(0).saturating_mul(4);
            host.read(Registers::Configuration, offset, bytes)?;
        }
        let header_type = byte(&space, HEADER_TYPE);
        if header_type & !SEVERAL_FUNCTIONS != 0 {
            let problem = "it is a bridge";
            return Err(ConfigurationProblem::Unsupported(problem));
        }
        let mut configuration = Self {
            own: vec![OwnByte::Host; EXPRESS_SIZE],
            bars: [None; BAR_COUNT],
            interrupts: None,
            initial_starts: Vec::new(),
            has_pin: byte(&space, INTERRUPT_PIN) != 0,
            is_memory_enabled: byte(&space, COMMAND) & COMMAND_MEMORY != 0,
        };
        configuration.provide(HEADER_TYPE, &[header_type & !SEVERAL_FUNCTIONS], &[]);
        configuration.provide(EXPANSION_ROM, &[0; 4], &[]);
        // Without a pin, the guest expects no interrupt over it.
        configuration.provide(INTERRUPT_LINE, &[0, 0], &[0xff]);
        configuration.add_bars(host, &space, max_width)?;
        configuration.add_capabilities(&space);
        configuration.hide_extended_capabilities(&space);
        // The rest of the space of a conventional function does not exist.
        if let Some(rest) = configuration.own.get_mut(size..) {
            rest.fill(OwnByte::Kiln {
                value: 0,
                writable: 0,
            });
        }
        Ok(configuration)
    }

    /// Lets Kiln provide some bytes. Bits without a mask are read-only.
    fn provide(&mut self, offset: usize, values: &[u8], writable: &[u8]) {
        let masks = writable.iter().copied().chain(std::iter::repeat(0));
        let bytes = self.own.iter_mut().skip(offset);
        for ((byte, value), writable) in bytes.zip(values).zip(masks) {
            let value = *value;
            *byte = OwnByte::Kiln { value, writable };
        }
    }

    /// Adds the memory BARs without an address. Kiln does not offer I/O BARs, which PCI Express
    /// functions have only for old software.
    fn add_bars(
        &mut self,
        host: &dyn HostFunction,
        space: &[u8],
        max_width: BarWidth,
    ) -> Result<(), ConfigurationProblem> {
        self.provide(BARS, &[0; BAR_COUNT * 4], &[]);
        let mut is_second_half = false;
        for (index, bar) in self.bars.iter_mut().enumerate() {
            let register = word(space, bar_offset(index));
            if std::mem::take(&mut is_second_half) || register & BAR_IS_IO != 0 {
                continue;
            }
            is_second_half = register & BAR_IS_64_BIT != 0;
            let size = host.area(Registers::Bar(index))?.size;
            if size.is_power_of_two() {
                *bar = Some(Bar {
                    size,
                    width: if is_second_half {
                        max_width
                    } else {
                        BarWidth::Bits32
                    },
                    is_prefetchable: register & BAR_IS_PREFETCHABLE != 0,
                });
            }
        }
        Ok(())
    }

    /// Sets the initial address of a BAR, which must be a multiple of its size.
    pub(crate) fn place_bar(&mut self, index: usize, address: u64) {
        let Some(Some(bar)) = self.bars.get(index) else {
            return;
        };
        let (kind, length) = match bar.width {
            BarWidth::Bits32 => (0, 4),
            BarWidth::Bits64 => (BAR_IS_64_BIT, 8),
        };
        let kind = kind
            | if bar.is_prefetchable {
                BAR_IS_PREFETCHABLE
            } else {
                0
            };
        // The lowest bits have the type of the BAR.
        let writable = !bar.size.saturating_sub(1) & !0b1111;
        let value = address & writable | u64::from(kind);
        let (value, writable) = (value.to_le_bytes(), writable.to_le_bytes());
        let (value, writable) = (value.split_at(length).0, writable.split_at(length).0);
        self.provide(bar_offset(index), value, writable);
    }

    /// Offers the interrupt over a pin to the guest, on this line of the interrupt controller.
    pub(crate) fn offer_pin(&mut self, line: u32) {
        /// The pin INTA, which is the one of the first function in a slot.
        const FIRST_PIN: u8 = 1;
        let line = u8::try_from(line).unwrap_or(0);
        self.provide(INTERRUPT_LINE, &[line, FIRST_PIN], &[0xff]);
    }

    /// Replaces the bytes in `data` that Kiln provides.
    pub(crate) fn replace_own(&self, offset: usize, data: &mut [u8]) {
        for (byte, own) in data.iter_mut().zip(self.own.iter().skip(offset)) {
            if let OwnByte::Kiln { value, .. } = own {
                *byte = *value;
            }
        }
    }

    /// Writes to the bytes that Kiln provides, and returns the parts of the write for the
    /// function, with their offsets.
    pub(crate) fn write<'data>(
        &mut self,
        offset: usize,
        data: &'data [u8],
    ) -> Vec<(usize, &'data [u8])> {
        let mut parts: Vec<(usize, &[u8])> = Vec::new();
        let bytes = self.own.iter_mut().enumerate().skip(offset);
        for (index, (position, own)) in bytes.take(data.len()).enumerate() {
            let OwnByte::Kiln { value, writable } = own else {
                match parts.last_mut() {
                    Some((start, part)) if start.saturating_add(part.len()) == position => {
                        let first = index.saturating_sub(part.len());
                        *part = &data[first..=index];
                    }
                    _ => parts.push((position, &data[index..=index])),
                }
                if position == COMMAND {
                    self.is_memory_enabled = data[index] & COMMAND_MEMORY != 0;
                }
                continue;
            };
            *value = *value & !*writable | data[index] & *writable;
        }
        parts
    }

    /// Returns the BARs and the ranges that Kiln provides instead of the function.
    pub(crate) fn trapped_ranges(&self) -> Vec<(usize, Range<u64>)> {
        match self.interrupts {
            Some(InterruptPlace::Msix(place)) => place.ranges().to_vec(),
            Some(InterruptPlace::Msi(_)) | None => Vec::new(),
        }
    }

    /// Returns whether the guest has enabled its BARs.
    pub(crate) fn is_memory_enabled(&self) -> bool {
        self.is_memory_enabled
    }

    /// Returns whether a write to these bytes disables the BARs.
    pub(crate) fn disables_memory(offset: usize, data: &[u8]) -> bool {
        let command = COMMAND.checked_sub(offset);
        let command = command.and_then(|index| data.get(index));
        command.is_some_and(|command| command & COMMAND_MEMORY == 0)
    }

    /// Returns the address ranges of the BARs.
    pub(crate) fn bar_ranges(&self) -> BarRanges {
        let mut ranges = [None; BAR_COUNT];
        if !self.is_memory_enabled {
            return ranges;
        }
        for (index, (range, bar)) in ranges.iter_mut().zip(&self.bars).enumerate() {
            let Some(bar) = bar else { continue };
            let low = u64::from(self.own_word(bar_offset(index)) & !0b1111);
            let high = match bar.width {
                BarWidth::Bits32 => 0,
                BarWidth::Bits64 => u64::from(self.own_word(bar_offset(index).saturating_add(4))),
            };
            *range = Some(BusRange {
                start: low | high << 32,
                size: bar.size,
            });
        }
        ranges
    }

    /// Returns 32 bits that Kiln provides.
    pub(crate) fn own_word(&self, offset: usize) -> u32 {
        let mut bytes = [0; 4];
        self.replace_own(offset, &mut bytes);
        u32::from_le_bytes(bytes)
    }
}

/// Returns the offset of a BAR.
fn bar_offset(index: usize) -> usize {
    index.saturating_mul(4).saturating_add(BARS)
}

/// Returns a byte of the configuration space, or 0 behind its end.
fn byte(space: &[u8], offset: usize) -> u8 {
    space.get(offset).copied().unwrap_or(0)
}

/// Returns 32 bits of the configuration space, or 0 behind its end.
fn word(space: &[u8], offset: usize) -> u32 {
    let bytes = space.get(offset..).and_then(<[u8]>::first_chunk);
    bytes.copied().map_or(0, u32::from_le_bytes)
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests;
