//! The I/O APIC: turns the interrupt lines of devices that are not on PCI into interrupt messages.
//!
//! KVM emulates the local APICs, and Kiln emulates the I/O APIC (split irqchip, decision 0012).
//! This does not slow down interrupts: when the guest programs a line, Kiln converts the entry into
//! a message, and passes only this message to KVM for each interrupt.
//!
//! The devices of Kiln have edge-triggered interrupts. If the guest selects level-triggered mode
//! for their lines, it also gets one message for each signal. Only PCI devices of the host have
//! level-triggered interrupts ([`LevelSource`]).

mod redirection;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use kiln_bus::{BusDevice, BusRange};
use kiln_hypervisor::INTERRUPT_PINS;
use serde::{Deserialize, Serialize};

use crate::{
    Interrupt, InterruptError, InterruptRouter, InterruptSignal, LevelInterruptController,
    LevelSource,
};
use redirection::Redirection;

/// The offset of the register that selects another register (`IOREGSEL`).
const SELECT: u64 = 0x00;

/// The offset of the window to the selected register (`IOWIN`).
const WINDOW: u64 = 0x10;

/// The index of the ID register, which has the ID in bits 24 to 27.
const ID: u8 = 0x00;

/// The index of the version register.
const VERSION: u8 = 0x01;

/// The index of the arbitration register, which returns the ID.
const ARBITRATION: u8 = 0x02;

/// The index of the first redirection register. Each line has two registers.
const FIRST_LINE: u8 = 0x10;

/// The version of the 82093AA. The next version adds an EOI register for level-triggered
/// interrupts, which this I/O APIC does not have.
const VERSION_82093AA: u32 = 0x11;

/// The saved state of an I/O APIC. The default is the state after a reset.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IoApicState {
    /// The ID.
    id: u8,
    /// The index of the selected register.
    selected: u8,
    /// The lines.
    lines: Vec<LineState>,
}

impl Default for IoApicState {
    fn default() -> Self {
        Self::new(IoApic::LEGACY_LINES)
    }
}

impl IoApicState {
    /// Returns the state after a reset of an I/O APIC with all 24 lines of a PC. The lines from
    /// [`IoApic::FIRST_PCI_LINE`] are for the pins of PCI devices.
    #[must_use]
    pub fn with_pci_lines() -> Self {
        Self::new(INTERRUPT_PINS)
    }

    /// Returns the state after a reset of an I/O APIC with this number of lines.
    fn new(lines: u32) -> Self {
        Self {
            id: 0,
            selected: 0,
            lines: (0..lines).map(|_| LineState::default()).collect(),
        }
    }
}

/// The saved state of an I/O APIC line.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LineState {
    /// The redirection entry.
    redirection: Redirection,
    /// Whether an interrupt is pending, because it was raised while the line was masked.
    is_pending: bool,
}

/// An I/O APIC.
#[derive(Debug)]
pub struct IoApic {
    /// The router, which delivers the interrupts.
    router: Arc<InterruptRouter>,
    /// The registers.
    registers: Mutex<Registers>,
}

/// The registers of an I/O APIC.
#[derive(Debug)]
struct Registers {
    /// The ID.
    id: u8,
    /// The index of the selected register.
    selected: u8,
    /// The lines.
    lines: Vec<Line>,
}

/// A line of an I/O APIC.
#[derive(Debug)]
struct Line {
    /// The redirection entry.
    redirection: Redirection,
    /// The interrupt of the line, which is connected while the line is not masked.
    interrupt: Interrupt,
    /// The devices with a level-triggered interrupt.
    sources: Vec<Weak<dyn LevelSource>>,
}

impl IoApic {
    /// The address range of the registers, which is the same on every PC.
    pub const ADDRESSES: BusRange = BusRange {
        start: 0xfec0_0000,
        size: 0x20,
    };

    /// The number of lines without PCI devices that use a pin. A PC has 24. Only a few legacy
    /// devices use them, and Linux initialises each line with several accesses that cause exits.
    pub const LEGACY_LINES: u32 = 8;

    /// The first line for the pins of PCI devices. Linux gives the lines below 16 to legacy
    /// devices.
    pub const FIRST_PCI_LINE: u32 = 16;

    /// The number of lines for the pins of PCI devices.
    pub const PCI_LINES: u32 = INTERRUPT_PINS - Self::FIRST_PCI_LINE;

    /// Returns an I/O APIC with this state. A new VM uses the default.
    ///
    /// # Errors
    ///
    /// Fails if the state has another number of lines, or if the hypervisor refuses.
    pub fn new(router: &Arc<InterruptRouter>, state: &IoApicState) -> Result<Self, InterruptError> {
        let line_count = u32::try_from(state.lines.len()).unwrap_or(u32::MAX);
        if ![Self::LEGACY_LINES, INTERRUPT_PINS].contains(&line_count) {
            return Err(InterruptError::WrongState);
        }
        let lines = state
            .lines
            .iter()
            .map(|state| Line::new(router, *state))
            .collect::<Vec<_>>();
        let connected = lines.iter().filter_map(|line| {
            let message = line.redirection.message()?;
            Some((&line.interrupt, message))
        });
        let connected: Vec<_> = connected.collect();
        Interrupt::connect_all(&connected)?;
        Ok(Self {
            router: Arc::clone(router),
            registers: Mutex::new(Registers {
                id: state.id,
                selected: state.selected,
                lines,
            }),
        })
    }

    /// Returns the state for a snapshot. No device may signal a line concurrently.
    #[must_use]
    pub fn state(&self) -> IoApicState {
        let registers = self.registers();
        IoApicState {
            id: registers.id,
            selected: registers.selected,
            lines: registers.lines.iter().map(Line::state).collect(),
        }
    }

    /// Returns whether there are lines for the pins of PCI devices.
    #[must_use]
    pub fn has_pci_lines(&self) -> bool {
        let count = u32::try_from(self.registers().lines.len());
        count.is_ok_and(|count| count > Self::FIRST_PCI_LINE)
    }

    /// Resets the registers. The signals remain valid, and pending interrupts are discarded.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor refuses.
    pub fn reset(&self) -> Result<(), InterruptError> {
        let mut registers = self.registers();
        registers.id = 0;
        registers.selected = 0;
        registers.lines.iter_mut().try_for_each(Line::reset)
    }

    /// Returns the signal that raises the interrupt of a line.
    ///
    /// # Errors
    ///
    /// Fails if the line does not exist.
    pub fn signal(&self, line: u32) -> Result<InterruptSignal, InterruptError> {
        let registers = self.registers();
        let index = usize::try_from(line).ok();
        let found = index.and_then(|index| registers.lines.get(index));
        let found = found.ok_or(InterruptError::NoSuchLine { line })?;
        Ok(found.interrupt.signal())
    }

    /// Locks the registers. The lock cannot be poisoned, because no code panics while it holds the
    /// lock.
    fn registers(&self) -> MutexGuard<'_, Registers> {
        self.registers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

impl Line {
    /// Returns a line with this state. Its interrupt is not connected yet.
    fn new(router: &Arc<InterruptRouter>, state: LineState) -> Self {
        let line = Self {
            redirection: state.redirection,
            interrupt: Interrupt::new(router),
            sources: Vec::new(),
        };
        if state.is_pending {
            line.interrupt.trigger();
        }
        line
    }

    /// Returns the state for a snapshot.
    fn state(&self) -> LineState {
        LineState {
            redirection: self.redirection,
            is_pending: self.interrupt.is_pending(),
        }
    }

    /// Resets the line.
    fn reset(&mut self) -> Result<(), InterruptError> {
        self.redirection = Redirection::default();
        self.update()?;
        self.interrupt.forget_pending();
        self.sources().for_each(|source| source.set_message(None));
        Ok(())
    }

    /// Connects or disconnects the interrupt according to the redirection entry.
    fn update(&mut self) -> Result<(), InterruptError> {
        match self.redirection.message() {
            Some(message) => self.interrupt.connect(message),
            None => self.interrupt.disconnect(),
        }
    }

    /// Returns the devices with a level-triggered interrupt.
    fn sources(&self) -> impl Iterator<Item = Arc<dyn LevelSource>> {
        self.sources.iter().filter_map(Weak::upgrade)
    }

    /// Passes the message to the devices with a level-triggered interrupt. `pin` is the number of
    /// the line.
    fn update_sources(&self, router: &InterruptRouter, pin: u32) -> Result<(), InterruptError> {
        let mut sources = self.sources().peekable();
        if sources.peek().is_none() {
            return Ok(());
        }
        let message = self.redirection.message();
        if let Some(message) = message {
            router.route_pin(pin, message)?;
        }
        sources.for_each(|source| source.set_message(message));
        Ok(())
    }
}

impl LevelInterruptController for IoApic {
    fn add_source(&self, line: u32, source: &Arc<dyn LevelSource>) -> Result<(), InterruptError> {
        let mut registers = self.registers();
        let index = usize::try_from(line).ok();
        let found = index.and_then(|index| registers.lines.get_mut(index));
        let found = found.ok_or(InterruptError::NoSuchLine { line })?;
        found.sources.retain(|source| source.strong_count() > 0);
        found.sources.push(Arc::downgrade(source));
        found.update_sources(&self.router, line)
    }

    fn end_interrupt(&self, vector: u8) {
        let registers = self.registers();
        let lines = registers.lines.iter();
        let ended = lines.filter(|line| line.redirection.level_vector() == Some(vector));
        let sources: Vec<_> = ended.flat_map(Line::sources).collect();
        drop(registers);
        for source in sources {
            source.unmask();
        }
    }
}

impl Registers {
    /// Returns the line that a register belongs to, and whether the register is the upper half of
    /// the redirection entry.
    fn line(&mut self, register: u8) -> Option<(&mut Line, bool)> {
        let position = register.checked_sub(FIRST_LINE)?;
        let line = self.lines.get_mut(usize::from(position / 2))?;
        Some((line, position % 2 == 1))
    }

    /// Reads the selected register.
    fn read(&mut self) -> u32 {
        match self.selected {
            ID | ARBITRATION => u32::from(self.id) << 24,
            VERSION => {
                // The number of lines is at most 24.
                let last = u32::try_from(self.lines.len().saturating_sub(1)).unwrap_or(0);
                last << 16 | VERSION_82093AA
            }
            register => match self.line(register) {
                Some((line, true)) => line.redirection.upper(),
                Some((line, false)) => line.redirection.lower(),
                None => 0,
            },
        }
    }

    /// Writes the selected register. Returns the devices whose level-triggered interrupt the line
    /// can no longer end.
    #[must_use = "the devices must be unmasked"]
    fn write(&mut self, router: &InterruptRouter, value: u32) -> Vec<Arc<dyn LevelSource>> {
        let register = self.selected;
        if register == ID {
            let [.., id] = value.to_le_bytes();
            self.id = id & 0x0f;
            return Vec::new();
        }
        let Some((line, is_upper)) = self.line(register) else {
            return Vec::new();
        };
        let level_vector = line.redirection.level_vector();
        if is_upper {
            line.redirection.set_upper(value);
        } else {
            line.redirection.set_lower(value);
        }
        // The guest cannot cause this error, and could not handle it.
        let pin = u32::from(register.saturating_sub(FIRST_LINE) / 2);
        let updated = line.update();
        if let Err(error) = updated.and_then(|()| line.update_sources(router, pin)) {
            log::error!("the I/O APIC cannot change a line: {error}");
        }
        if level_vector.is_none() || level_vector == line.redirection.level_vector() {
            return Vec::new();
        }
        line.sources().collect()
    }
}

/// The registers have 32 bits. Accesses of other sizes have no effect.
impl BusDevice for IoApic {
    fn read(&self, offset: u64, data: &mut [u8]) {
        let Ok(data) = <&mut [u8; 4]>::try_from(data) else {
            return;
        };
        let mut registers = self.registers();
        *data = match offset {
            SELECT => u32::from(registers.selected).to_le_bytes(),
            WINDOW => registers.read().to_le_bytes(),
            _ => return,
        };
    }

    fn write(&self, offset: u64, data: &[u8]) {
        let Ok(value) = <[u8; 4]>::try_from(data) else {
            return;
        };
        let mut registers = self.registers();
        let sources = match offset {
            WINDOW => registers.write(&self.router, u32::from_le_bytes(value)),
            SELECT => {
                registers.selected = value[0];
                return;
            }
            _ => return,
        };
        drop(registers);
        // The guest can end the interrupt of the previous vector later, or never. A crash kernel
        // does so with an interrupt of the crashed one. A device whose cause persists signals its
        // interrupt again.
        for source in sources {
            source.unmask();
        }
    }
}

#[cfg(test)]
mod tests;
