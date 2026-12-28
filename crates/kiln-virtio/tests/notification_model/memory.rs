//! Guest memory that the model checker can observe, in place of `src/memory.rs`.
//!
//! The memory consists of 16-bit atomics of loom, because all fields that both sides access at the
//! same time have 16 bits. As in `kiln-memory`, these fields have acquire loads and release stores,
//! and a copy of other data has no ordering. A copy is a sequence of relaxed accesses here, so a
//! copy that the ring index does not order correctly can return old data.

use std::cell::Cell;
use std::marker::PhantomData;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use kiln_units::{ByteSize, GuestAddress};
use loom::sync::atomic::AtomicU16;
use thiserror::Error;
use zerocopy::{FromBytes, Immutable, IntoBytes};

/// The size of an atomic in bytes.
const WORD: usize = size_of::<u16>();

loom::thread_local! {
    /// Whether [`fence`] has no effect in this thread.
    static OMITS_FENCES: Cell<bool> = Cell::new(false);
}

/// Removes the memory barriers from the code that this thread runs from now on.
pub(crate) fn omit_fences() {
    OMITS_FENCES.with(|omits| omits.set(true));
}

/// A memory barrier, unless [`omit_fences`] has removed it.
pub(crate) fn fence(ordering: Ordering) {
    if !OMITS_FENCES.with(Cell::get) {
        loom::sync::atomic::fence(ordering);
    }
}

/// The error of an access outside the memory.
#[derive(Debug, Error)]
#[error("guest address {address} is misaligned or outside the memory")]
pub(crate) struct MemoryError {
    /// The address.
    address: GuestAddress,
}

/// A valid range. The queue only checks that it exists.
pub(crate) struct HostRange<'a>(PhantomData<&'a GuestMemory>);

/// Guest memory that starts at address zero.
#[derive(Clone, Debug)]
pub(crate) struct GuestMemory {
    /// The content. The `Arc` is not one of loom, because its reference count is not a part of the
    /// model.
    words: Arc<[AtomicU16]>,
}

impl GuestMemory {
    /// Returns memory of this size, filled with zeros.
    pub(crate) fn new(size: ByteSize) -> Self {
        let count = size.as_usize() / WORD;
        Self {
            words: (0..count).map(|_| AtomicU16::new(0)).collect(),
        }
    }

    /// Returns the words of a range.
    fn words(&self, address: GuestAddress, size: usize) -> Result<&[AtomicU16], MemoryError> {
        let start = ByteSize::from_bytes(address.as_u64()).as_usize();
        let words = (start / WORD)..(start.saturating_add(size) / WORD);
        let is_aligned = start.is_multiple_of(WORD) && size.is_multiple_of(WORD);
        let words = self.words.get(words).filter(|_| is_aligned);
        words.ok_or(MemoryError { address })
    }

    pub(crate) fn host_range(
        &self,
        address: GuestAddress,
        size: ByteSize,
    ) -> Result<HostRange<'_>, MemoryError> {
        self.words(address, size.as_usize())?;
        Ok(HostRange(PhantomData))
    }

    pub(crate) fn read_bytes(
        &self,
        address: GuestAddress,
        bytes: &mut [u8],
    ) -> Result<(), MemoryError> {
        let words = self.words(address, bytes.len())?;
        for (bytes, word) in bytes.as_chunks_mut().0.iter_mut().zip(words) {
            *bytes = word.load(Ordering::Relaxed).to_ne_bytes();
        }
        Ok(())
    }

    pub(crate) fn write_bytes(
        &self,
        address: GuestAddress,
        bytes: &[u8],
    ) -> Result<(), MemoryError> {
        let words = self.words(address, bytes.len())?;
        for (bytes, word) in bytes.as_chunks().0.iter().zip(words) {
            word.store(u16::from_ne_bytes(*bytes), Ordering::Relaxed);
        }
        Ok(())
    }

    pub(crate) fn read<T: FromBytes + IntoBytes>(
        &self,
        address: GuestAddress,
    ) -> Result<T, MemoryError> {
        let mut value = T::new_zeroed();
        self.read_bytes(address, value.as_mut_bytes())?;
        Ok(value)
    }

    pub(crate) fn write<T: IntoBytes + Immutable>(
        &self,
        address: GuestAddress,
        value: &T,
    ) -> Result<(), MemoryError> {
        self.write_bytes(address, value.as_bytes())
    }

    pub(crate) fn load_acquire(&self, address: GuestAddress) -> Result<u16, MemoryError> {
        let words = self.words(address, WORD)?;
        Ok(words[0].load(Ordering::Acquire))
    }

    pub(crate) fn store_release(
        &self,
        address: GuestAddress,
        value: u16,
    ) -> Result<(), MemoryError> {
        self.words(address, WORD)?[0].store(value, Ordering::Release);
        Ok(())
    }
}
