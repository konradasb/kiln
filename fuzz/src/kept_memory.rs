//! Guest memory that is reused for the next input.
//!
//! The creation and release of guest memory take 12 system calls, longer than most inputs of a
//! target without a device session. Such a target therefore borrows its memory. The memory returns
//! to zero after each input, so the result of an input does not depend on the inputs before it.

use std::cell::RefCell;
use std::ops::Deref;
use std::thread;

use kiln_memory::{Backing, GuestMemory, RamRange};
use kiln_units::{ByteSize, GuestAddress};

/// The size of a page, the unit in which Kiln tracks writes.
const PAGE: ByteSize = ByteSize::from_kib(4);

thread_local! {
    /// The memory that no input uses. Tests run targets in several threads.
    static UNUSED: RefCell<Vec<GuestMemory>> = const { RefCell::new(Vec::new()) };
}

/// Borrowed guest memory. It must be dropped after all devices that use it, so a target declares it
/// first.
#[derive(Debug)]
pub(crate) struct KeptMemory(GuestMemory);

impl KeptMemory {
    /// Returns memory of zeros with this size, which starts at address zero.
    pub(crate) fn new(size: ByteSize) -> Self {
        let ram = RamRange {
            start: GuestAddress::new(0),
            size,
        };
        let kept = UNUSED.with_borrow_mut(|unused| {
            let mut memories = unused.iter();
            let index = memories.position(|memory| memory.boot_ranges().eq([ram]))?;
            Some(unused.swap_remove(index))
        });
        Self(kept.unwrap_or_else(|| {
            let memory = GuestMemory::new(&[ram], Backing::Memfd).unwrap();
            memory.track_written_pages();
            memory
        }))
    }

    /// Zeroes the written pages.
    fn clear(&self) {
        for region in self.0.take_written_pages() {
            let pages = (0_u64..).step_by(64).zip(&region.pages);
            for (first, word) in pages {
                for page in (0..64).filter(|page| word >> page & 1 == 1) {
                    let offset = ByteSize::from_bytes((first + page) * PAGE.as_u64());
                    let address = region.range.start.checked_add(offset).unwrap();
                    self.0.write_bytes(address, &[0; PAGE.as_usize()]).unwrap();
                }
            }
        }
        // The zeros were tracked too.
        let _ = self.0.take_written_pages();
    }
}

impl Deref for KeptMemory {
    type Target = GuestMemory;

    fn deref(&self) -> &GuestMemory {
        &self.0
    }
}

impl Drop for KeptMemory {
    fn drop(&mut self) {
        // After a panic, a device can still have requests in flight.
        if !thread::panicking() {
            self.clear();
            UNUSED.with_borrow_mut(|unused| unused.push(self.0.clone()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn used_memory_returns_to_zero() {
        const SIZE: ByteSize = ByteSize::from_kib(512);
        let end = GuestAddress::new(SIZE.as_u64() - 1);
        {
            let memory = KeptMemory::new(SIZE);
            for address in [GuestAddress::new(0), GuestAddress::new(0x1fff), end] {
                memory.write_bytes(address, &[1]).unwrap();
            }
            // Memory of another size is separate.
            KeptMemory::new(PAGE).read::<u8>(end).unwrap_err();
        }
        let memory = KeptMemory::new(SIZE);
        // Only the page is unused, so this is the memory from before.
        assert_eq!(UNUSED.with_borrow(Vec::len), 1);
        let mut content = vec![1; SIZE.as_usize()];
        memory
            .read_bytes(GuestAddress::new(0), &mut content)
            .unwrap();
        assert!(content.iter().all(|byte| *byte == 0));
    }
}
