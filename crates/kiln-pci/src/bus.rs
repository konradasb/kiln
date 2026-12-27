//! The PCI bus: its slots, its functions and the addresses of their BARs.

use std::collections::BTreeMap;
use std::fmt::Debug;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, RwLock};

use kiln_bus::{Bus, BusDevice, BusError, BusRange};
use kiln_hypervisor::ReadOnlyMemoryController;
use kiln_units::GuestAddress;
use thiserror::Error;

use crate::configuration_page::ConfigurationPage;
use crate::{Configuration, ConfigurationMemory, Identity};

/// The size of the initial BAR address range of each slot.
const SLOT_RANGE_SIZE: u64 = 1 << 20;

/// The maximum number of BARs of a function.
pub const BAR_COUNT: usize = 6;

/// The address ranges of the BARs of a function. A BAR that does not exist or that the guest has
/// disabled has none.
pub type BarRanges = [Option<BusRange>; BAR_COUNT];

/// A PCI function. Each device has exactly one.
/// Several vCPUs may call it concurrently. The guest controls every offset, length and value.
pub trait Function: Debug + Send + Sync {
    /// Reads from the configuration space.
    fn read_configuration(&self, offset: usize, data: &mut [u8]);

    /// Writes to the configuration space.
    fn write_configuration(&self, offset: usize, data: &[u8]);

    /// Returns whether the configuration space can change without a write to it, or a read of it
    /// has a side effect. Each read by the guest then causes a VM exit.
    fn has_live_configuration(&self) -> bool;

    /// Returns the address ranges that the guest has assigned to the BARs. Only a write to the
    /// configuration space changes them.
    fn bars(&self) -> BarRanges;

    /// Reads from a BAR. The caller sets all bits of `data` in advance.
    fn read_bar(&self, bar: usize, offset: u64, data: &mut [u8]);

    /// Writes to a BAR.
    fn write_bar(&self, bar: usize, offset: u64, data: &[u8]);

    /// Tells the function at which address the guest can access a BAR from now on, or that it no
    /// longer can. A function whose registers are memory adds this memory to the guest here. The
    /// bus calls this method for one BAR of the function at a time.
    fn place_bar(&self, _bar: usize, _start: Option<GuestAddress>) {}
}

/// An error of the PCI bus.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[non_exhaustive]
pub enum PciError {
    /// The slot already has a function.
    #[error("PCI slot {} is in use", slot.number())]
    SlotTaken {
        /// The slot.
        slot: Slot,
    },
}

/// A slot of the PCI bus.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Slot(u8);

impl Slot {
    /// The slot of the host bridge.
    const HOST_BRIDGE: Self = Self(0);

    /// The number of slots, including that of the host bridge.
    const COUNT: u8 = 32;

    /// Returns the slot with this number, or `None` if the number is out of range or belongs to the
    /// host bridge.
    #[must_use]
    pub fn new(number: u8) -> Option<Self> {
        (1..Self::COUNT).contains(&number).then_some(Self(number))
    }

    /// Returns all slots except that of the host bridge.
    pub fn all() -> impl Iterator<Item = Self> {
        (1..Self::COUNT).map(Self)
    }

    /// Returns the number of the slot.
    #[must_use]
    pub fn number(self) -> u8 {
        self.0
    }

    /// Returns the requester ID of function 0 in this slot, which identifies the sender of a
    /// message-signalled interrupt. The bus number is 0.
    #[must_use]
    pub fn requester_id(self) -> u16 {
        u16::from(self.0) << 3
    }

    /// The addresses in [`PciBus::BAR_ADDRESSES`] behind the initial ranges of all slots, for
    /// functions whose BARs do not fit into those.
    pub const BEHIND_FIRST_BARS: BusRange = {
        let used = SLOT_RANGE_SIZE.saturating_mul(1 << 5);
        let all = PciBus::BAR_ADDRESSES;
        BusRange {
            start: all.start.saturating_add(used),
            size: all.size.saturating_sub(used),
        }
    };

    /// Returns the initial address range of the BAR in this slot. The size must be a power of two
    /// of at most 1 MiB.
    #[must_use]
    pub fn first_bar(self, size: u64) -> BusRange {
        let offset = u64::from(self.0).saturating_mul(SLOT_RANGE_SIZE);
        BusRange {
            start: PciBus::BAR_ADDRESSES.start.saturating_add(offset),
            size: size.min(SLOT_RANGE_SIZE),
        }
    }
}

/// The PCI bus of a guest.
#[derive(Debug)]
pub struct PciBus {
    /// The functions, by slot.
    functions: RwLock<BTreeMap<Slot, Entry>>,
    /// The BARs, by address.
    bars: Bus,
    /// Maps the configuration pages into the guest. Without it, each configuration space read
    /// causes a VM exit.
    memory_controller: Option<Arc<dyn ReadOnlyMemoryController>>,
    /// The configuration pages of empty slots. The first function in a slot takes over the page.
    empty_slot_pages: Mutex<BTreeMap<Slot, ConfigurationPage>>,
    /// The addresses for BARs above the RAM, if there are any.
    high_addresses: OnceLock<BusRange>,
}

/// A function on the bus.
#[derive(Clone, Debug)]
struct Entry {
    /// The function.
    function: Arc<dyn Function>,
    /// The starts of its BARs in [`PciBus::bars`], for the mapped ones.
    mapped_at: [Option<u64>; BAR_COUNT],
    /// The state of its configuration page.
    copy: SpaceCopy,
}

/// The state of a function's configuration page.
#[derive(Clone, Debug)]
enum SpaceCopy {
    /// The guest has not read the configuration space yet. The first read maps the page.
    Unread,
    /// The page is mapped, and the guest reads it without a VM exit.
    Mapped(Arc<ConfigurationPage>),
    /// The function has no page. Each read by the guest causes a VM exit.
    Never,
}

impl PciBus {
    /// The address range for BARs below 4 GiB. The guest cannot access a BAR outside of it and of
    /// the range of [`BarWindow::above_ram`].
    pub const BAR_ADDRESSES: BusRange = BusRange {
        start: 0xc000_0000,
        size: 0x2000_0000,
    };

    /// Returns a bus with a host bridge, which guests require to detect the bus.
    ///
    /// With a memory controller, the first read of a configuration space maps its page, and later
    /// reads cause no VM exit. A restored or forked guest rarely reads any configuration space, so
    /// its VM needs no pages in advance.
    #[must_use]
    pub fn new(memory_controller: Option<Arc<dyn ReadOnlyMemoryController>>) -> Self {
        let bus = Self {
            functions: RwLock::default(),
            bars: Bus::default(),
            memory_controller,
            empty_slot_pages: Mutex::default(),
            high_addresses: OnceLock::new(),
        };
        let bridge = bus.entry(Slot::HOST_BRIDGE, Arc::new(HostBridge::new()));
        bus.functions
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(Slot::HOST_BRIDGE, bridge);
        bus
    }

    /// Gives the host bridge the identity that firmware requires. EDK2 has a build for machines
    /// with the PVH protocol and without emulated chipset, and this build recognises its platform
    /// by this identity.
    ///
    /// The guest must not run yet.
    pub fn identify_to_firmware(&self) {
        let bridge = Arc::new(HostBridge::for_firmware());
        let mut functions = self
            .functions
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = functions.get_mut(&Slot::HOST_BRIDGE) {
            if let SpaceCopy::Mapped(page) = &entry.copy {
                page.refresh(&*bridge);
            }
            entry.function = bridge;
        }
    }

    /// Maps the configuration pages of the host bridge and of these slots, which must be empty.
    /// This saves the first read of the guest 0.1 ms per page. The guest sees an empty slot until a
    /// function is inserted.
    ///
    /// The guest must not run while a function is inserted into one of the slots, because the
    /// update of the page is not atomic.
    pub fn prepare_slots(&self, slots: impl IntoIterator<Item = Slot>) {
        let Some(controller) = &self.memory_controller else {
            return;
        };
        self.map_copy(Slot::HOST_BRIDGE);
        let mut pages = self
            .empty_slot_pages
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for slot in slots {
            let address = ConfigurationMemory::address_of(slot);
            match ConfigurationPage::of_empty_slot(Arc::clone(controller), address) {
                Ok(page) => {
                    pages.insert(slot, page);
                }
                // The first read of a function in the slot tries again.
                Err(error) => log::debug!("PCI slot {} is not prepared: {error}", slot.number()),
            }
        }
    }

    /// Maps the configuration pages of all functions, for a guest that is about to boot and will
    /// read them. The caller should do this before a vCPU runs. Afterwards, each page costs a VM
    /// exit, and KVM has to wait for the vCPU.
    pub fn map_configuration_pages(&self) {
        let slots: Vec<_> = {
            let functions = self
                .functions
                .read()
                .unwrap_or_else(PoisonError::into_inner);
            functions.keys().copied().collect()
        };
        for slot in slots {
            self.map_copy(slot);
        }
    }

    /// Returns the entry of a function whose BAR is not mapped yet. The function takes over the
    /// configuration page of the slot, if there is one.
    fn entry(&self, slot: Slot, function: Arc<dyn Function>) -> Entry {
        let prepared = self
            .empty_slot_pages
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&slot);
        let copy = match prepared {
            Some(page) if !function.has_live_configuration() => {
                page.refresh(&*function);
                SpaceCopy::Mapped(Arc::new(page))
            }
            _ => SpaceCopy::Unread,
        };
        Entry {
            function,
            mapped_at: [None; BAR_COUNT],
            copy,
        }
    }

    /// Maps the configuration page of a function, unless it has been mapped or cannot be.
    fn map_copy(&self, slot: Slot) {
        let mut functions = self
            .functions
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        // The lock is held until the page is mapped, so that no concurrent write is missed.
        let entry = functions.get_mut(&slot);
        let Some(entry) = entry.filter(|entry| matches!(entry.copy, SpaceCopy::Unread)) else {
            return;
        };
        entry.copy = SpaceCopy::Never;
        if entry.function.has_live_configuration() {
            return;
        }
        let Some(controller) = &self.memory_controller else {
            return;
        };
        let address = ConfigurationMemory::address_of(slot);
        match ConfigurationPage::new(Arc::clone(controller), address, &*entry.function) {
            Ok(page) => entry.copy = SpaceCopy::Mapped(Arc::new(page)),
            Err(error) => {
                log::warn!("PCI slot {} is slow to configure: {error}", slot.number());
            }
        }
    }

    /// Adds a function to a slot.
    ///
    /// # Errors
    ///
    /// Fails if the slot is in use.
    pub fn insert(&self, slot: Slot, function: Arc<dyn Function>) -> Result<(), PciError> {
        let mut functions = self
            .functions
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        if functions.contains_key(&slot) {
            return Err(PciError::SlotTaken { slot });
        }
        functions.insert(slot, self.entry(slot, function));
        drop(functions);
        // The BARs of a restored function can be enabled already.
        self.map(slot);
        Ok(())
    }

    /// Removes the function from a slot, and returns it.
    pub fn remove(&self, slot: Slot) -> Option<Arc<dyn Function>> {
        let mut functions = self
            .functions
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        let entry = functions.remove(&slot)?;
        for (bar, start) in entry.mapped_at.into_iter().enumerate() {
            if let Some(start) = start {
                self.bars.remove(start);
                entry.function.place_bar(bar, None);
            }
        }
        Some(entry.function)
    }

    /// Reads from a configuration space. If the slot is empty, all bits of `data` remain set, as on
    /// real hardware.
    pub(crate) fn read_configuration(&self, address: ConfigurationAddress, data: &mut [u8]) {
        data.fill(0xff);
        let Some(entry) = self.entry_at(address) else {
            return;
        };
        entry.function.read_configuration(address.offset, data);
        if matches!(entry.copy, SpaceCopy::Unread) {
            self.map_copy(address.slot);
        }
    }

    /// Writes to a configuration space.
    pub(crate) fn write_configuration(&self, address: ConfigurationAddress, data: &[u8]) {
        if let Some(Entry { function, .. }) = self.entry_at(address) {
            function.write_configuration(address.offset, data);
            self.map(address.slot);
            self.update_page(address.slot);
        }
    }

    /// Updates the configuration page of a function after a write.
    fn update_page(&self, slot: Slot) {
        let mut functions = self
            .functions
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(entry) = functions.get_mut(&slot) else {
            return;
        };
        if entry.function.has_live_configuration() {
            entry.copy = SpaceCopy::Never;
        }
        let Entry { function, copy, .. } = entry.clone();
        drop(functions);
        if let SpaceCopy::Mapped(page) = copy {
            page.refresh(&*function);
        }
    }

    /// Returns the entry of the function at an address. The lock is released before the function is
    /// called, so a slow function cannot block the others.
    fn entry_at(&self, address: ConfigurationAddress) -> Option<Entry> {
        let functions = self
            .functions
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        functions.get(&address.slot).cloned()
    }

    /// Maps the BARs of a function at the addresses that the guest has assigned. The lock is held
    /// meanwhile, so that the last of several concurrent writes determines the addresses.
    fn map(&self, slot: Slot) {
        let mut functions = self
            .functions
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(entry) = functions.get_mut(&slot) else {
            return;
        };
        let Entry {
            function,
            mapped_at,
            ..
        } = entry;
        let ranges = function.bars();
        let starts = ranges.map(|range| range.map(|range| range.start));
        if starts == *mapped_at {
            return;
        }
        // All BARs that move leave their addresses first, so that two BARs can exchange them.
        for (bar, (place, start)) in mapped_at.iter_mut().zip(starts).enumerate() {
            if let Some(old) = place.take_if(|old| Some(*old) != start) {
                self.bars.remove(old);
                function.place_bar(bar, None);
            }
        }
        for (bar, (place, range)) in mapped_at.iter_mut().zip(ranges).enumerate() {
            // If the guest assigns overlapping ranges, the BAR that was mapped first keeps its
            // addresses.
            if place.is_none()
                && let Some(range) = range.filter(|range| self.is_in_window(*range))
                && self.insert_bar(bar, range, function).is_ok()
            {
                *place = Some(range.start);
                function.place_bar(bar, Some(GuestAddress::new(range.start)));
            }
        }
    }

    /// Returns whether a range is entirely within one of the windows.
    fn is_in_window(&self, range: BusRange) -> bool {
        let windows = [Some(&Self::BAR_ADDRESSES), self.high_addresses.get()];
        windows.into_iter().flatten().any(|window| {
            let offset = range.start.checked_sub(window.start);
            let end = offset.and_then(|offset| offset.checked_add(range.size));
            end.is_some_and(|end| end <= window.size)
        })
    }

    /// Adds a BAR of a function to [`Self::bars`].
    fn insert_bar(
        &self,
        index: usize,
        range: BusRange,
        function: &Arc<dyn Function>,
    ) -> Result<(), BusError> {
        let function = Arc::clone(function);
        self.bars.insert(range, Arc::new(Bar { function, index }))
    }
}

/// The target of a configuration space access.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ConfigurationAddress {
    /// The slot of the function.
    slot: Slot,
    /// The offset in its configuration space.
    offset: usize,
}

impl ConfigurationAddress {
    /// Returns the target, or `None` if it cannot exist. There is one bus, and each device has one
    /// function.
    pub(crate) fn new(bus: u64, slot: u64, function: u64, offset: u64) -> Option<Self> {
        let slot = u8::try_from(slot).ok().filter(|slot| *slot < Slot::COUNT)?;
        (bus == 0 && function == 0).then_some(Self {
            slot: Slot(slot),
            offset: usize::try_from(offset).ok()?,
        })
    }
}

/// An address range for BARs, as a device on the memory bus.
#[derive(Debug)]
pub struct BarWindow {
    /// The bus.
    bus: Arc<PciBus>,
    /// The first address.
    start: u64,
}

impl BarWindow {
    /// Returns the window at [`PciBus::BAR_ADDRESSES`].
    #[must_use]
    pub fn below_4_gib(bus: Arc<PciBus>) -> Self {
        let start = PciBus::BAR_ADDRESSES.start;
        Self { bus, start }
    }

    /// Returns the window for large BARs, above the RAM. A bus has at most one, which remains at the
    /// addresses of the first call. The guest must not run yet.
    #[must_use]
    pub fn above_ram(bus: Arc<PciBus>, addresses: BusRange) -> Self {
        let start = bus.high_addresses.get_or_init(|| addresses).start;
        Self { bus, start }
    }
}

impl BusDevice for BarWindow {
    fn read(&self, offset: u64, data: &mut [u8]) {
        self.bus.bars.read(self.start.saturating_add(offset), data);
    }

    fn write(&self, offset: u64, data: &[u8]) {
        self.bus.bars.write(self.start.saturating_add(offset), data);
    }
}

/// The BAR of a function, as a device on [`PciBus::bars`].
#[derive(Debug)]
struct Bar {
    /// The function.
    function: Arc<dyn Function>,
    /// The index of the BAR.
    index: usize,
}

impl BusDevice for Bar {
    fn read(&self, offset: u64, data: &mut [u8]) {
        self.function.read_bar(self.index, offset, data);
    }

    fn write(&self, offset: u64, data: &[u8]) {
        self.function.write_bar(self.index, offset, data);
    }
}

/// The host bridge. It has no registers besides its configuration space.
#[derive(Debug)]
struct HostBridge(Configuration);

impl HostBridge {
    /// Returns a host bridge with the identity of QEMU's PCI Express host bridge.
    fn new() -> Self {
        Self::with_identity(0x1b36, 0x0008)
    }

    /// Returns a host bridge with the identity that EDK2 defines as `CLOUDHV_DEVICE_ID`.
    fn for_firmware() -> Self {
        Self::with_identity(0x8086, 0x0d57)
    }

    /// Returns a host bridge with these IDs.
    fn with_identity(vendor: u16, device: u16) -> Self {
        Self(Configuration::new(&Identity {
            vendor,
            device,
            class: [0x06, 0x00, 0x00],
            ..Identity::default()
        }))
    }
}

impl Function for HostBridge {
    fn read_configuration(&self, offset: usize, data: &mut [u8]) {
        self.0.read(offset, data);
    }

    fn write_configuration(&self, _offset: usize, _data: &[u8]) {}

    fn has_live_configuration(&self) -> bool {
        false
    }

    fn bars(&self) -> BarRanges {
        [None; BAR_COUNT]
    }

    fn read_bar(&self, _bar: usize, _offset: u64, _data: &mut [u8]) {}

    fn write_bar(&self, _bar: usize, _offset: u64, _data: &[u8]) {}
}

#[cfg(test)]
mod tests;
