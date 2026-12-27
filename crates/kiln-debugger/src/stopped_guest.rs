//! Access to a stopped guest by virtual address, with the registers of its vCPUs.

use std::collections::BTreeMap;

use kiln_units::GuestAddress;

use crate::{Architecture, Guest, GuestError, Registers, Translation, translate};

/// The bit that is set in the addresses of a kernel.
const KERNEL_HALF: u64 = 1 << 63;

/// The bit of CR3 that selects the page tables of user mode, if an x86-64 Linux kernel isolates its
/// page tables (KPTI).
const USER_TABLES: u64 = 1 << 12;

/// The size of the smallest page.
const PAGE_SIZE: u64 = 4096;

/// The registers that have been read since the guest stopped.
pub(crate) type RegisterCache = BTreeMap<usize, Registers>;

/// A stopped guest.
pub(crate) struct StoppedGuest<'guest> {
    /// The guest.
    guest: &'guest mut dyn Guest,
    /// The registers.
    cache: &'guest mut RegisterCache,
}

impl<'guest> StoppedGuest<'guest> {
    /// Returns the guest. The cache must be empty if the guest has run since its last use.
    pub(crate) fn new(guest: &'guest mut dyn Guest, cache: &'guest mut RegisterCache) -> Self {
        Self { guest, cache }
    }

    /// Returns the guest itself.
    pub(crate) fn guest(&mut self) -> &mut dyn Guest {
        self.guest
    }

    /// Returns the registers of a vCPU.
    pub(crate) fn registers(&mut self, vcpu: usize) -> Result<Registers, GuestError> {
        if let Some(registers) = self.cache.get(&vcpu) {
            return Ok(registers.clone());
        }
        let registers = self.guest.registers(vcpu)?;
        self.cache.insert(vcpu, registers.clone());
        Ok(registers)
    }

    /// Changes the registers of a vCPU.
    pub(crate) fn set_registers(
        &mut self,
        vcpu: usize,
        registers: &Registers,
    ) -> Result<(), GuestError> {
        // The change of one register can affect others, such as the stack pointer of a mode.
        self.cache.remove(&vcpu);
        self.guest.set_registers(vcpu, registers)
    }

    /// Translates an address as a vCPU does. The other vCPUs can help with addresses of the
    /// kernel, for example if this vCPU has not enabled paging yet.
    pub(crate) fn translate(&mut self, vcpu: usize, address: u64) -> Option<Translation> {
        if let Some(translation) = self.translate_on(vcpu, address) {
            return Some(translation);
        }
        if address & KERNEL_HALF == 0 {
            return None;
        }
        let others = self.guest.vcpus().into_iter();
        others
            .filter(|other| *other != vcpu)
            .find_map(|other| self.translate_on(other, address))
    }

    /// Translates an address with the page tables of one vCPU. The result is in RAM.
    fn translate_on(&mut self, vcpu: usize, address: u64) -> Option<Translation> {
        let mut registers = self.registers(vcpu).ok()?;
        if let Some(translation) = self.translate_with(&registers, address) {
            return Some(translation);
        }
        let is_user_mode = registers.value("cs") & 3 == 3;
        let tables = registers.value("cr3");
        let is_isolated = is_user_mode && tables & USER_TABLES != 0;
        if registers.architecture() != Architecture::X86_64 || !is_isolated {
            return None;
        }
        registers.set_value("cr3", tables & !USER_TABLES);
        self.translate_with(&registers, address)
    }

    /// Translates an address with these registers. The result is in RAM.
    fn translate_with(&self, registers: &Registers, address: u64) -> Option<Translation> {
        let read_entry = |address| {
            let mut entry = [0; 8];
            self.guest.read_memory(address, &mut entry).ok()?;
            Some(u64::from_le_bytes(entry))
        };
        let translation = translate(registers, address, read_entry)?;
        let is_ram = self
            .guest
            .read_memory(translation.address, &mut [0])
            .is_ok();
        is_ram.then_some(translation)
    }

    /// Reads memory by virtual address. The result is shorter if only the start is mapped.
    pub(crate) fn read(
        &mut self,
        vcpu: usize,
        address: u64,
        length: usize,
    ) -> Result<Vec<u8>, GuestError> {
        let mut bytes = vec![0; length];
        let mut length = 0;
        for (start, piece) in self.pieces(vcpu, address, &mut bytes) {
            if self.guest.read_memory(start, piece).is_err() {
                break;
            }
            length = piece.len().saturating_add(length);
        }
        bytes.truncate(length);
        if bytes.is_empty() {
            return Err(GuestError::NoMemory);
        }
        Ok(bytes)
    }

    /// Writes memory by virtual address. Fails without an effect if a part is not mapped.
    pub(crate) fn write(
        &mut self,
        vcpu: usize,
        address: u64,
        bytes: &mut [u8],
    ) -> Result<(), GuestError> {
        let length = bytes.len();
        let pieces = self.pieces(vcpu, address, bytes);
        if pieces.iter().map(|(_, piece)| piece.len()).sum::<usize>() != length {
            return Err(GuestError::NoMemory);
        }
        for (start, piece) in pieces {
            self.guest.write_memory(start, piece)?;
        }
        Ok(())
    }

    /// Splits bytes at virtual addresses into pieces with contiguous physical addresses. The
    /// pieces end at the first address that is not mapped.
    fn pieces<'bytes>(
        &mut self,
        vcpu: usize,
        mut address: u64,
        mut bytes: &'bytes mut [u8],
    ) -> Vec<(GuestAddress, &'bytes mut [u8])> {
        let mut pieces = Vec::new();
        while !bytes.is_empty() {
            let Some(translation) = self.translate(vcpu, address) else {
                break;
            };
            // A large page can extend beyond the RAM, which consists of small pages.
            let small_page = PAGE_SIZE.saturating_sub(translation.address.as_u64() % PAGE_SIZE);
            let contiguous = translation.contiguous.as_u64().min(small_page);
            let length = usize::try_from(contiguous)
                .unwrap_or(usize::MAX)
                .min(bytes.len());
            let (piece, rest) = bytes.split_at_mut(length);
            pieces.push((translation.address, piece));
            bytes = rest;
            // The address space ends here if the sum overflows, so there are no more bytes.
            let size = u64::try_from(length).unwrap_or(u64::MAX);
            let Some(next) = address.checked_add(size) else {
                break;
            };
            address = next;
        }
        pieces
    }
}
