//! A passed-through function on the PCI bus of the guest.

use std::cmp::Reverse;
use std::ops::Range;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use kiln_hypervisor::DeviceMemoryController;
use kiln_interrupts::InterruptRouter;
use kiln_memory::DeviceMemory;
use kiln_pci::{BAR_COUNT, BarRanges, BarWidth, Function, Slot};
use kiln_units::{ByteSize, GuestAddress, PciAddress};

use crate::configuration::{COMMAND, COMMAND_BUS_MASTER, ConfigurationProblem, GuestConfiguration};
use crate::host_function::{HostFunction, Registers};
use crate::interrupts::{Interrupts, Messages};
use crate::pin_interrupt::{PinConnection, PinInterrupt};
use crate::{BarSpace, PAGE_SIZE, PassthroughError};

/// The parts of the VM that a passed-through function uses.
#[derive(Clone, Debug)]
pub struct GuestSide {
    /// Maps registers of the function into the guest.
    pub memory: Arc<dyn DeviceMemoryController>,
    /// Delivers the interrupts.
    pub interrupts: Arc<InterruptRouter>,
    /// The maximum width of a BAR.
    pub bar_width: BarWidth,
    /// The line for the interrupt pin of the function, if the guest has level-triggered lines.
    pub pin: Option<PinConnection>,
}

/// A function of the host on the PCI bus of the guest.
#[derive(Debug)]
pub struct PassedThroughFunction {
    /// The function.
    host: Arc<dyn HostFunction>,
    /// The state that the guest changes.
    state: Mutex<State>,
}

/// The state that the guest changes.
#[derive(Debug)]
struct State {
    /// The configuration space.
    configuration: GuestConfiguration,
    /// The interrupts.
    interrupts: Interrupts,
    /// The registers that the guest accesses directly.
    direct: DirectRegisters,
}

/// The registers that the guest accesses without an exit.
#[derive(Debug)]
struct DirectRegisters {
    /// Maps the registers into the guest.
    controller: Arc<dyn DeviceMemoryController>,
    /// The mapped ranges of all BARs.
    parts: Vec<DirectPart>,
}

/// A range of a BAR that the guest can access without an exit.
#[derive(Debug)]
struct DirectPart {
    /// The BAR.
    bar: usize,
    /// The offset in the BAR.
    offset: u64,
    /// The registers.
    memory: Arc<DeviceMemory>,
    /// The guest address of the BAR on the bus, if it has one.
    bar_start: Option<GuestAddress>,
    /// The guest address at which the registers are mapped, if they are. They remain mapped if the
    /// hypervisor refuses to remove them.
    mapped_at: Option<GuestAddress>,
}

impl PassedThroughFunction {
    /// Prepares a function for a slot of the guest, and assigns initial addresses to its BARs.
    ///
    /// # Errors
    ///
    /// Fails if the function is of an unsupported kind, if the BARs do not fit into the address
    /// space, or if the host refuses an operation.
    pub fn new(
        address: PciAddress,
        host: Arc<dyn HostFunction>,
        slot: Slot,
        guest: &GuestSide,
        space: &mut BarSpace,
    ) -> Result<Self, PassthroughError> {
        let configuration = GuestConfiguration::new(&*host, guest.bar_width);
        let mut configuration = configuration.map_err(|problem| match problem {
            ConfigurationProblem::Read(source) => PassthroughError::Refused {
                address,
                action: "read the configuration space",
                source,
            },
            ConfigurationProblem::Unsupported(reason) => {
                PassthroughError::Unsupported { address, reason }
            }
        })?;
        let connection = guest.pin.as_ref().filter(|_| configuration.has_pin);
        let pin = connection.map(|connection| {
            configuration.offer_pin(connection.line);
            PinInterrupt::new(Arc::clone(&host), &guest.interrupts, connection)
        });
        let interrupts = Interrupts {
            messages: Messages::new(configuration.interrupts, &guest.interrupts, slot)?,
            pin: pin.transpose()?,
        };
        let parts =
            direct_parts(&*host, &configuration).map_err(|source| PassthroughError::Refused {
                address,
                action: "map the registers",
                source,
            })?;
        place_bars(&mut configuration, space).map_err(|size| PassthroughError::NoAddresses {
            address,
            size: ByteSize::from_bytes(size),
        })?;
        Ok(Self {
            host,
            state: Mutex::new(State {
                configuration,
                interrupts,
                direct: DirectRegisters {
                    controller: Arc::clone(&guest.memory),
                    parts,
                },
            }),
        })
    }

    /// Stops the function before it leaves the guest or before the guest reboots: disables its
    /// interrupts and its accesses to memory, and resets it.
    pub fn stop(&self) {
        let mut state = self.state();
        state.interrupts.disable(&*self.host);
        state.direct.withdraw_all();
        // Not every function has a reset. It could otherwise write to the memory of the next guest.
        if let Err(error) = disable_bus_master(&*self.host) {
            log::error!("cannot end the memory accesses of a passed-through device: {error}");
        }
        if let Err(error) = self.host.reset() {
            log::error!("cannot reset a passed-through device: {error}");
        }
    }

    /// Returns the initial addresses of the BARs to the free ones.
    pub fn release_addresses(&self, space: &mut BarSpace) {
        for start in std::mem::take(&mut self.state().configuration.initial_starts) {
            space.release(start);
        }
    }

    /// Locks the state. The lock cannot be poisoned, because no code panics while it holds the
    /// lock.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Function for PassedThroughFunction {
    fn read_configuration(&self, offset: usize, data: &mut [u8]) {
        let position = u64::try_from(offset).unwrap_or(u64::MAX);
        // Without a response, all bits remain set, as on real hardware.
        let _ = self.host.read(Registers::Configuration, position, data);
        self.state().configuration.replace_own(offset, data);
    }

    fn write_configuration(&self, offset: usize, data: &[u8]) {
        let mut state = self.state();
        let State {
            configuration,
            interrupts,
            direct,
        } = &mut *state;
        if GuestConfiguration::disables_memory(offset, data) {
            // The host kernel refuses accesses to the registers from then on. KVM would end the VM
            // if another vCPU still used the mapping.
            direct.withdraw_all();
        }
        for (offset, part) in configuration.write(offset, data) {
            let position = u64::try_from(offset).unwrap_or(u64::MAX);
            if let Err(error) = self.host.write(Registers::Configuration, position, part) {
                log::debug!("a passed-through device refuses a write at {offset:#x}: {error}");
            }
        }
        interrupts.update(configuration, &*self.host);
        if configuration.is_memory_enabled() {
            direct.place_all();
        }
    }

    fn has_live_configuration(&self) -> bool {
        // The function changes status registers by itself.
        true
    }

    fn bars(&self) -> BarRanges {
        self.state().configuration.bar_ranges()
    }

    fn read_bar(&self, bar: usize, offset: u64, data: &mut [u8]) {
        if let Messages::Msix { table, place, .. } = &self.state().interrupts.messages {
            if let Some(offset) = offset_in(place.table, bar, offset, place.table_size()) {
                return table.read_table(offset, data);
            }
            if let Some(offset) = offset_in(place.pending, bar, offset, place.pending_size()) {
                return table.read_pending(offset, data);
            }
        }
        // Without a response, all bits remain set, as on real hardware.
        let _ = self.host.read(Registers::Bar(bar), offset, data);
    }

    fn write_bar(&self, bar: usize, offset: u64, data: &[u8]) {
        if let Messages::Msix { table, place, .. } = &self.state().interrupts.messages {
            if let Some(offset) = offset_in(place.table, bar, offset, place.table_size()) {
                return table.write_table(offset, data);
            }
            if offset_in(place.pending, bar, offset, place.pending_size()).is_some() {
                return;
            }
        }
        if let Err(error) = self.host.write(Registers::Bar(bar), offset, data) {
            log::debug!("a passed-through device refuses a write to BAR {bar}: {error}");
        }
    }

    fn place_bar(&self, bar: usize, start: Option<GuestAddress>) {
        let mut state = self.state();
        let is_enabled = state.configuration.is_memory_enabled();
        let parts = state.direct.parts.iter_mut();
        for part in parts.filter(|part| part.bar == bar) {
            part.bar_start = start;
        }
        state.direct.withdraw_moved();
        if is_enabled {
            state.direct.place_all();
        }
    }
}

impl Drop for PassedThroughFunction {
    fn drop(&mut self) {
        let mut state = self.state();
        state.interrupts.disable(&*self.host);
        state.direct.withdraw_all();
    }
}

impl DirectRegisters {
    /// Maps all registers whose BAR has an address and that are not mapped yet.
    fn place_all(&mut self) {
        for part in &mut self.parts {
            let start = part.bar_start.filter(|_| part.mapped_at.is_none());
            let start = start.and_then(|start| start.as_u64().checked_add(part.offset));
            let Some(start) = start.map(GuestAddress::new) else {
                continue;
            };
            match self.controller.add_device_memory(start, &part.memory) {
                Ok(()) => part.mapped_at = Some(start),
                // Each access exits, and `read_bar` or `write_bar` performs it.
                Err(error) => log::warn!("registers of a device at {start} are slow: {error}"),
            }
        }
    }

    /// Unmaps the registers of the BARs that have moved.
    fn withdraw_moved(&mut self) {
        self.withdraw(|part| {
            let start = part.bar_start.map(GuestAddress::as_u64);
            let start = start.and_then(|start| start.checked_add(part.offset));
            start != part.mapped_at.map(GuestAddress::as_u64)
        });
    }

    /// Unmaps all registers.
    fn withdraw_all(&mut self) {
        self.withdraw(|_| true);
    }

    /// Unmaps the registers of some parts. After an error, the next call tries again.
    fn withdraw(&mut self, is_chosen: impl Fn(&DirectPart) -> bool) {
        for part in self.parts.iter_mut().filter(|part| is_chosen(part)) {
            let Some(start) = part.mapped_at else {
                continue;
            };
            match self.controller.remove_device_memory(start) {
                Ok(()) => part.mapped_at = None,
                // The mapping still exists, and a second one for the same registers could not be
                // removed any more.
                Err(error) => {
                    log::error!("cannot unmap the registers of a device at {start}: {error}");
                }
            }
        }
    }
}

/// Ends the accesses of a function to memory. The driver of the next guest permits them again.
fn disable_bus_master(host: &dyn HostFunction) -> std::io::Result<()> {
    let offset = u64::try_from(COMMAND).map_err(std::io::Error::other)?;
    let mut command = [0];
    host.read(Registers::Configuration, offset, &mut command)?;
    let command = command.map(|command| command & !COMMAND_BUS_MASTER);
    host.write(Registers::Configuration, offset, &command)
}

/// Returns the offset in a table, if a BAR access starts in it.
fn offset_in(place: (usize, u64), bar: usize, offset: u64, size: u64) -> Option<u64> {
    let (table_bar, start) = place;
    let offset = offset.checked_sub(start).filter(|_| table_bar == bar)?;
    (offset < size).then_some(offset)
}

/// Maps the registers that a guest can access directly: all mappable ranges, except the pages with
/// the MSI-X table and the pending bits.
fn direct_parts(
    host: &dyn HostFunction,
    configuration: &GuestConfiguration,
) -> std::io::Result<Vec<DirectPart>> {
    let mut parts = Vec::new();
    let trapped = configuration.trapped_ranges();
    let bars = configuration.bars.iter().enumerate();
    for (bar, _) in bars.filter(|(_, bar)| bar.is_some()) {
        let mut ranges = host.area(Registers::Bar(bar))?.mappable;
        for (_, trapped) in trapped.iter().filter(|(index, _)| *index == bar) {
            ranges = ranges
                .into_iter()
                .flat_map(|range| without(&range, trapped))
                .collect();
        }
        for range in ranges {
            parts.push(DirectPart {
                bar,
                offset: range.start,
                memory: Arc::new(host.map(bar, &range)?),
                bar_start: None,
                mapped_at: None,
            });
        }
    }
    Ok(parts)
}

/// Returns a range without the pages of another one.
fn without(range: &Range<u64>, hole: &Range<u64>) -> impl Iterator<Item = Range<u64>> + use<> {
    let start = hole.start & !(PAGE_SIZE - 1);
    let end = hole
        .end
        .checked_next_multiple_of(PAGE_SIZE)
        .unwrap_or(u64::MAX);
    let before = range.start..range.end.min(start);
    let behind = range.start.max(end)..range.end;
    [before, behind].into_iter().filter(|part| !part.is_empty())
}

/// Assigns initial addresses to all BARs. The largest ones come first, which leaves the smallest
/// gaps.
///
/// # Errors
///
/// Fails with the size of the first BAR that does not fit.
fn place_bars(configuration: &mut GuestConfiguration, space: &mut BarSpace) -> Result<(), u64> {
    let mut bars: Vec<_> = (0..BAR_COUNT)
        .zip(configuration.bars)
        .filter_map(|(index, bar)| Some((bar?, index)))
        .collect();
    bars.sort_unstable_by_key(|(bar, index)| Reverse((bar.size, *index)));
    let mut taken = Vec::new();
    for (bar, index) in bars {
        let Some(start) = space.take(bar.size, bar.width) else {
            for start in taken {
                space.release(start);
            }
            return Err(bar.size);
        };
        taken.push(start);
        configuration.place_bar(index, start);
    }
    configuration.initial_starts = taken;
    Ok(())
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests;
