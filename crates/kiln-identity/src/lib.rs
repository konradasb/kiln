//! VM identity: `VMClock` and VM generation ID, which tell a guest that it is a clone.
//!
//! Two guests restored from one snapshot start with identical memory, and therefore with identical
//! random numbers, keys and names. Each VM has a unique identity, which a guest compares with the
//! previous one. The identity consists of two pages that are read-only to the guest:
//!
//! - **`VMClock`**, a page that programs in the guest can map. It signals a disruption of the time
//!   counters, and that the guest is a clone.
//! - **`VMGenID`**, 16 random bytes for the guest's kernel, which reseeds its random number
//!   generator from them.
//!
//! The identity is not part of a snapshot, so two VMs cannot share one by mistake. The pages are
//! also not part of guest RAM. A restore can therefore replace them without loading the surrounding
//! memory, and the guest cannot modify them.
#![forbid(unsafe_code)]
#![cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod clock_page;

use std::fmt;
use std::sync::Arc;

use kiln_bus::BusRange;
use kiln_hypervisor::{HypervisorError, ReadOnlyMemoryController};
use kiln_memory::{Backing, GuestMemory, MemoryError, RamRange};
use kiln_units::{ByteSize, GuestAddress};
use thiserror::Error;
use zerocopy::{FromBytes, IntoBytes};

use clock_page::ClockPage;

/// The page size, which is the granularity of memory protection in the guest.
const PAGE_SIZE: u64 = 4096;

/// Error while creating an identity.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum IdentityError {
    /// The memory of the pages could not be allocated.
    #[error("cannot allocate the pages of the VM identity: {0}")]
    Memory(#[from] MemoryError),
    /// The hypervisor could not map the pages into the guest.
    #[error("cannot map the pages of the VM identity into the guest: {0}")]
    Hypervisor(#[from] HypervisorError),
}

/// The random values that make an identity unique.
#[derive(Clone, Copy, FromBytes, IntoBytes)]
#[repr(C)]
pub struct IdentitySeed {
    /// The VM generation ID.
    generation: [u8; 16],
    /// The disruption marker of `VMClock`, which changes when the time counters are disrupted.
    disruption: u64,
    /// The clone counter of `VMClock`, which changes when the guest is cloned.
    copy: u64,
    /// The sequence number of the `VMClock` page.
    sequence: u64,
}

impl IdentitySeed {
    /// The size in bytes.
    pub const SIZE: usize = size_of::<Self>();

    /// Creates a seed from random bytes, which must not be used for anything else.
    #[must_use]
    pub fn from_random(bytes: [u8; Self::SIZE]) -> Self {
        zerocopy::transmute!(bytes)
    }
}

/// The guest seeds its random number generator with these bytes, so the output omits them.
impl fmt::Debug for IdentitySeed {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("IdentitySeed")
            .finish_non_exhaustive()
    }
}

/// The identity of a VM. The guest can read it until this value is dropped.
#[derive(Debug)]
pub struct Identity {
    /// The two pages.
    memory: GuestMemory,
    /// Maps the pages into the guest.
    controller: Arc<dyn ReadOnlyMemoryController>,
}

impl Identity {
    /// The guest address range of the `VMClock` page.
    pub const CLOCK: BusRange = BusRange {
        start: 0xfeb0_0000,
        size: PAGE_SIZE,
    };

    /// The guest address range of the VM generation ID. The ID has its own page, because programs
    /// that map the `VMClock` page must not see it.
    pub const GENERATION: BusRange = BusRange {
        start: 0xfeb0_1000,
        size: 16,
    };

    /// Creates an identity and maps it into the guest.
    ///
    /// # Errors
    ///
    /// Fails if the memory cannot be allocated, or the hypervisor rejects the mapping.
    pub fn new(
        controller: Arc<dyn ReadOnlyMemoryController>,
        seed: IdentitySeed,
    ) -> Result<Self, IdentityError> {
        let pages = RamRange {
            start: GuestAddress::new(Self::CLOCK.start),
            size: ByteSize::from_bytes(2 * PAGE_SIZE),
        };
        let memory = GuestMemory::new(&[pages], Backing::Private)?;
        memory.write(pages.start, &ClockPage::new(&seed))?;
        let generation = GuestAddress::new(Self::GENERATION.start);
        memory.write_bytes(generation, &seed.generation)?;
        controller.add_read_only_memory(&memory)?;
        Ok(Self { memory, controller })
    }
}

impl Drop for Identity {
    fn drop(&mut self) {
        // A failure has no consequences, because the VM is about to be destroyed.
        let _ = self.controller.remove_read_only_memory(&self.memory);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    /// Records the memory that is mapped into the guest.
    #[derive(Debug, Default)]
    struct Shown(Mutex<Vec<GuestMemory>>);

    impl ReadOnlyMemoryController for Shown {
        fn add_read_only_memory(&self, memory: &GuestMemory) -> Result<(), HypervisorError> {
            self.0.lock().unwrap().push(memory.clone());
            Ok(())
        }

        fn remove_read_only_memory(&self, _memory: &GuestMemory) -> Result<(), HypervisorError> {
            self.0.lock().unwrap().pop().unwrap();
            Ok(())
        }
    }

    #[test]
    fn a_guest_sees_an_identity_while_there_is_one() {
        let shown = Arc::new(Shown::default());
        let mut random = [0; IdentitySeed::SIZE];
        random
            .iter_mut()
            .zip(1..)
            .for_each(|(byte, value)| *byte = value);
        let seed = IdentitySeed::from_random(random);
        let identity = Identity::new(shown.clone(), seed).unwrap();
        let read = |address, size: usize| {
            let mut bytes = vec![0; size];
            let address = GuestAddress::new(address);
            shown.0.lock().unwrap()[0]
                .read_bytes(address, &mut bytes)
                .unwrap();
            bytes
        };
        assert_eq!(read(Identity::GENERATION.start, 17)[..16], random[..16]);
        assert_eq!(read(Identity::GENERATION.start, 17)[16], 0);
        let clock = read(Identity::CLOCK.start, 4096);
        assert_eq!(clock[..4], *b"VCLK");
        // Programs that map the `VMClock` page must not see the seed of the kernel.
        assert!(!clock.windows(4).any(|part| part == &random[..4]));
        drop(identity);
        assert!(shown.0.lock().unwrap().is_empty());
        assert_eq!(format!("{seed:?}"), "IdentitySeed { .. }");
    }
}
