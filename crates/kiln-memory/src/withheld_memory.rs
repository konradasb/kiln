//! Memory whose content arrives after the first access.
//!
//! The Linux interface is `userfaultfd`. The first access to a missing page blocks the thread,
//! which can be a vCPU, the worker of a device or a system call, until the page is provided. A
//! guest can therefore run while its memory is still being loaded.
//!
//! Pages are not copied but moved, by changes of the page tables. This is the only operation that
//! preserves huge pages, and it requires Linux 6.8.
#![expect(unsafe_code, reason = "page tables are changed under the guest")]

use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use kiln_units::{ByteSize, GuestAddress};
use rustix::io::Errno;
use rustix::ioctl::{Updater, ioctl, opcode};

use crate::address_range::{AddressRange, address_range};
use crate::fault_file::{Origin, VERSION, Watched, has_feature, is_permitted, open, register};
use crate::written_pages::{BYTES_IN_PAGE, PAGE};
use crate::{GuestMemory, MemoryError, RamRange};

/// The feature to move pages.
const FEATURE_MOVE: u64 = 1 << 16;

/// The size of a message.
const MESSAGE_SIZE: usize = 32;

/// The type of a message that reports an access to a missing page.
const PAGE_FAULT: u8 = 0x12;

/// The offset of the address in this message.
const FAULT_ADDRESS: usize = 16;

/// The parameters to move pages: `struct uffdio_move`.
#[derive(Debug)]
#[repr(C)]
struct Move {
    /// The destination address.
    destination: u64,
    /// The source address.
    source: u64,
    /// The size in bytes.
    length: u64,
    /// The mode. Zero is the default.
    mode: u64,
    /// The number of moved bytes, or a negative error number.
    moved: i64,
}

/// The parameters to provide zero pages: `struct uffdio_zeropage`.
#[derive(Debug)]
#[repr(C)]
struct Zeros {
    /// The destination address.
    range: AddressRange,
    /// The mode. Zero is the default.
    mode: u64,
    /// The number of provided bytes, or a negative error number.
    provided: i64,
}

/// The ioctl number that ends the registration of a range.
const UNREGISTER: u32 = opcode::read::<AddressRange>(VERSION, 0x01);

/// The ioctl number that provides zero pages.
const ZEROS: u32 = opcode::read_write::<Zeros>(VERSION, 0x04);

/// The ioctl number that moves pages.
const MOVE: u32 = opcode::read_write::<Move>(VERSION, 0x05);

/// Withheld parts of guest memory. On drop, all missing pages become zeros.
#[derive(Debug)]
pub struct WithheldMemory {
    /// The memory.
    memory: GuestMemory,
    /// The file that reports accesses and accepts requests.
    file: OwnedFd,
}

impl WithheldMemory {
    /// Returns whether the kernel can provide withheld memory, or `None` if the host does not
    /// permit this process to find out.
    #[must_use]
    pub fn is_supported() -> Option<bool> {
        has_feature(FEATURE_MOVE)
    }

    /// Returns whether the host permits this process to withhold memory. The kernel can still lack
    /// the feature ([`Self::is_supported`]).
    #[must_use]
    pub fn is_permitted() -> bool {
        is_permitted(Origin::Everyone)
    }

    /// Withholds ranges, which must consist of whole unused pages. Used pages are not withheld, and
    /// cannot be provided.
    ///
    /// # Errors
    ///
    /// Fails if a range is not entirely in RAM, if the host does not permit the operation, or if
    /// its kernel is older than Linux 6.8.
    pub fn new(memory: &GuestMemory, ranges: &[RamRange]) -> Result<Self, MemoryError> {
        let size = ranges.iter().fold(ByteSize::ZERO, |sum, range| {
            sum.checked_add(range.size).unwrap_or(sum)
        });
        let refused = |source: Errno| refused(size, source);
        let file = open(FEATURE_MOVE, Origin::Everyone).map_err(refused)?;
        let withheld = Self {
            memory: memory.clone(),
            file,
        };
        for range in ranges {
            let range = address_range(memory, *range)?;
            register(&withheld.file, range, Watched::Missing).map_err(refused)?;
        }
        Ok(withheld)
    }

    /// Provides a range by moving it from the same addresses of `source`, and wakes the blocked
    /// threads. Every page of the range in the source must have been written. The source loses
    /// these pages.
    ///
    /// # Errors
    ///
    /// Fails if the range does not consist of whole pages that are present in the source and
    /// withheld here, or if this memory is a file: the kernel moves only private pages.
    pub fn provide(&self, source: &GuestMemory, range: RamRange) -> Result<(), MemoryError> {
        let destination = address_range(&self.memory, range)?;
        let source = address_range(source, range)?;
        let mut done = 0;
        while done < destination.length {
            let mut request = Move {
                destination: destination.start.saturating_add(done),
                source: source.start.saturating_add(done),
                length: destination.length.saturating_sub(done),
                mode: 0,
                moved: 0,
            };
            // SAFETY: the ioctl takes a `struct uffdio_move` and writes to it. Both ranges are
            // mapped guest memory, to which no references exist, so the content may change at any
            // time.
            let moved = unsafe { ioctl(&self.file, Updater::<MOVE, _>::new(&mut request)) };
            match moved {
                // After an interruption, the operation has to be repeated for the rest.
                Ok(()) | Err(Errno::AGAIN) => {}
                Err(source) => return Err(refused(range.size, source)),
            }
            done = done.saturating_add(u64::try_from(request.moved).unwrap_or(0));
        }
        Ok(())
    }

    /// Provides a range as zeros, without an allocation until the first write. Later writes
    /// allocate small pages. This method is therefore for ranges smaller than a huge page, and
    /// [`Self::release`] for larger ones.
    ///
    /// # Errors
    ///
    /// Fails if the range does not consist of whole withheld pages.
    pub fn provide_zeros(&self, range: RamRange) -> Result<(), MemoryError> {
        let AddressRange { start, length } = address_range(&self.memory, range)?;
        let mut done = 0;
        while done < length {
            let mut request = Zeros {
                range: AddressRange {
                    start: start.saturating_add(done),
                    length: length.saturating_sub(done),
                },
                mode: 0,
                provided: 0,
            };
            // SAFETY: the ioctl takes a `struct uffdio_zeropage` and writes to it. The range is
            // mapped guest memory, to which no references exist, so the content may change at any
            // time.
            let provided = unsafe { ioctl(&self.file, Updater::<ZEROS, _>::new(&mut request)) };
            match provided {
                Ok(()) | Err(Errno::AGAIN) => {}
                Err(source) => return Err(refused(range.size, source)),
            }
            done = done.saturating_add(u64::try_from(request.provided).unwrap_or(0));
        }
        Ok(())
    }

    /// Provides a zero page for a blocked access to a page whose content is not missing. The guest
    /// had returned this page to the host ([`GuestMemory::forget`]).
    ///
    /// # Errors
    ///
    /// Fails if the address is not in a withheld range.
    pub fn provide_again(&self, address: GuestAddress) -> Result<(), MemoryError> {
        let offset = address.as_u64() % BYTES_IN_PAGE;
        let page = RamRange {
            start: GuestAddress::new(address.as_u64().saturating_sub(offset)),
            size: PAGE,
        };
        match self.provide_zeros(page) {
            // Several threads can wait for the same page, and the page may have arrived after the
            // message.
            Err(MemoryError::Host { source, .. })
                if source.kind() == io::ErrorKind::AlreadyExists =>
            {
                Ok(())
            }
            result => result,
        }
    }

    /// Ends the withholding of a range, and wakes the blocked threads. The range is then unused
    /// memory, which contains zeros. The kernel keeps a list of withheld ranges, which becomes
    /// longer if the range is in the middle of one.
    ///
    /// # Errors
    ///
    /// Fails if the range does not consist of whole withheld pages, or if the number of ranges
    /// exceeds the limit of the kernel.
    pub fn release(&self, range: RamRange) -> Result<(), MemoryError> {
        let mut request = address_range(&self.memory, range)?;
        // SAFETY: the ioctl takes a `struct uffdio_range`. It changes the source of guest memory,
        // to which no references exist.
        unsafe { ioctl(&self.file, Updater::<UNREGISTER, _>::new(&mut request)) }
            .map_err(|source| refused(range.size, source))
    }

    /// Returns the next address that a thread has accessed, or `None` if there is no new access.
    /// The page may have been provided in the meantime.
    #[must_use]
    pub fn take_wanted(&self) -> Option<GuestAddress> {
        loop {
            let mut message = [0; MESSAGE_SIZE];
            // The read fails if there is no message.
            let length = rustix::io::read(&self.file, &mut message).ok()?;
            let address = message.get(FAULT_ADDRESS..)?.first_chunk()?;
            if length == MESSAGE_SIZE && message.first() == Some(&PAGE_FAULT) {
                return self.guest_address(u64::from_ne_bytes(*address));
            }
        }
    }

    /// Converts an address of this process to a guest address.
    fn guest_address(&self, address: u64) -> Option<GuestAddress> {
        self.memory.regions().find_map(|(range, _)| {
            let start = address_range(&self.memory, range).ok()?.start;
            let offset = address.checked_sub(start)?;
            (offset < range.size.as_u64())
                .then(|| range.start.checked_add(ByteSize::from_bytes(offset)))?
        })
    }
}

/// The file is readable after an access to a missing page.
impl AsFd for WithheldMemory {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }
}

/// Returns the error for an operation that the host refused.
fn refused(size: ByteSize, source: Errno) -> MemoryError {
    MemoryError::Host {
        action: "withhold or provide",
        size,
        source: source.into(),
    }
}

#[cfg(kani)]
mod proofs;

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::Duration;

    use super::*;
    use crate::{Backing, x86_64_layout};

    /// The size of the ranges that the tests withhold.
    const PIECE: u64 = 2 << 20;

    /// Returns a range by its index.
    fn piece(index: u64) -> RamRange {
        RamRange {
            start: GuestAddress::new(index * PIECE),
            size: ByteSize::from_bytes(PIECE),
        }
    }

    /// Returns 8 MiB of memory.
    fn memory() -> GuestMemory {
        let layout = x86_64_layout(ByteSize::from_mib(8));
        GuestMemory::new(&layout, Backing::Private).unwrap()
    }

    #[test]
    #[ignore = "needs a lab host"]
    fn an_access_blocks_until_its_page_arrives() {
        let (memory, source) = (memory(), memory());
        let withheld = WithheldMemory::new(&memory, &[piece(1), piece(3)]).unwrap();
        assert_eq!(withheld.take_wanted(), None);
        // Other memory is accessible.
        assert_eq!(memory.read::<u64>(piece(2).start).unwrap(), 0);

        let within = |index: u64| GuestAddress::new(index * PIECE + 0x5008);
        for index in [1, 3] {
            source.write(within(index), &index).unwrap();
            source.touch(piece(index)).unwrap();
        }
        thread::scope(|scope| {
            let read = |index: u64| {
                let memory = &memory;
                scope.spawn(move || memory.read::<u64>(within(index)).unwrap())
            };
            let first = read(1);
            let wanted = loop {
                if let Some(address) = withheld.take_wanted() {
                    break address;
                }
                thread::sleep(Duration::from_millis(1));
            };
            assert_eq!(wanted.as_u64() / PIECE, 1);
            assert!(!first.is_finished());
            withheld.provide(&source, piece(1)).unwrap();
            assert_eq!(first.join().unwrap(), 1);

            // Content can also arrive before the first access.
            withheld.provide(&source, piece(3)).unwrap();
            assert_eq!(read(3).join().unwrap(), 3);
            assert_eq!(withheld.take_wanted(), None);
        });
        // The range was moved, so it cannot be provided again.
        assert_eq!(source.read::<u64>(within(1)).unwrap(), 0);
        source.touch(piece(1)).unwrap();
        assert!(withheld.provide(&source, piece(1)).is_err());
    }

    #[test]
    #[ignore = "needs a lab host"]
    fn missing_pages_become_zeros_on_drop() {
        let memory = memory();
        let withheld = WithheldMemory::new(&memory, &[piece(2)]).unwrap();
        thread::scope(|scope| {
            let waiting = scope.spawn(|| memory.read::<u64>(piece(2).start).unwrap());
            while withheld.take_wanted().is_none() {
                thread::sleep(Duration::from_millis(1));
            }
            drop(withheld);
            assert_eq!(waiting.join().unwrap(), 0);
        });
    }

    #[test]
    #[ignore = "needs a lab host"]
    fn a_blocked_access_can_be_provided_with_zeros() {
        let memory = &memory();
        let withheld = WithheldMemory::new(memory, &[piece(0), piece(1), piece(2)]).unwrap();
        let pages = RamRange {
            start: GuestAddress::new(0x1000),
            size: ByteSize::from_kib(8),
        };
        thread::scope(|scope| {
            for (address, range) in [(pages.start, pages), (piece(1).start, piece(1))] {
                let waiting = scope.spawn(move || memory.read::<u64>(address).unwrap());
                while withheld.take_wanted().is_none() {
                    thread::sleep(Duration::from_millis(1));
                }
                if range == pages {
                    withheld.provide_zeros(range).unwrap();
                } else {
                    withheld.release(range).unwrap();
                }
                assert_eq!(waiting.join().unwrap(), 0);
                memory.write(address, &7_u64).unwrap();
                assert_eq!(memory.read::<u64>(address).unwrap(), 7);
            }
            // The surrounding pages are still withheld.
            for (address, range) in [(0x3000, 0), (2 * PIECE, 2)] {
                let address = GuestAddress::new(address);
                let waiting = scope.spawn(move || memory.read::<u64>(address).unwrap());
                while withheld.take_wanted() != Some(address) {
                    thread::sleep(Duration::from_millis(1));
                }
                assert!(!waiting.is_finished());
                withheld.release(piece(range)).unwrap();
                assert_eq!(waiting.join().unwrap(), 0);
            }
        });
        // The page is present and cannot be provided again.
        assert!(withheld.provide_zeros(pages).is_err());
    }

    #[test]
    fn only_ram_can_be_withheld() {
        let refused = WithheldMemory::new(&memory(), &[piece(4)]);
        assert!(refused.is_err());
    }
}
