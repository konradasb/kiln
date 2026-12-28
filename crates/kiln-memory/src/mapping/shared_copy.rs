//! Copies to and from memory that other threads and the guest access at the same time.
//!
//! Every access is a relaxed atomic load or store: of a word where the address is aligned, and of a
//! byte at the ends of a range. The guest can give the same buffer to two devices, so two threads
//! of Kiln can access the same bytes concurrently. With ordinary or volatile accesses, this would
//! be a data race, which is undefined behaviour in Rust. An atomic access also takes place at most
//! once, so a copied value cannot change after its validation.
//!
//! Two cases are outside the memory model of Rust, as in every VMM:
//!
//! - The guest, the kernel and other processes are not part of the model. Kiln relies on the
//!   hardware, where their accesses are equivalent to atomic accesses of another thread.
//! - Concurrent atomic accesses to the same bytes must have the same size. A guest can violate this
//!   with overlapping buffers of different alignment. The compiler emits one ordinary load or
//!   store for each access and assumes nothing about its value, so the result is a mixture of old
//!   and new bytes, which a hostile guest can write in any case.
//!
//! On x86-64 and aarch64, the copies compile to the same instructions as with volatile accesses.
//! There is no portable atomic access that is larger than a word.

use std::ptr::NonNull;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

/// The size of a single access to aligned data.
pub(super) const WORD: usize = size_of::<u64>();

/// Copies `destination.len()` bytes from shared memory.
///
/// # Safety
///
/// The bytes must be readable at `source` during the call. All concurrent writes to them must be
/// atomic, or come from outside this program.
pub(super) unsafe fn copy_out(source: NonNull<u8>, destination: &mut [u8]) {
    let head = source.align_offset(WORD).min(destination.len());
    let (head, rest) = destination.split_at_mut(head);
    // SAFETY: `head` is a part of `destination`, so the bytes are readable.
    unsafe { copy_out_bytes(source, head) };
    // SAFETY: the result is at most the end of the readable bytes.
    let mut source = unsafe { source.add(head.len()) };
    let (words, tail) = rest.as_chunks_mut::<WORD>();
    for word in words {
        // SAFETY: `WORD` more bytes are readable at `source`. It is aligned, because `head` ends at
        // the first aligned address unless it is the whole slice.
        *word = unsafe { load_word(source.cast()) }.to_ne_bytes();
        // SAFETY: the result is at most the end of the readable bytes.
        source = unsafe { source.add(WORD) };
    }
    // SAFETY: `tail` is the rest of `destination`.
    unsafe { copy_out_bytes(source, tail) };
}

/// Copies from shared memory byte by byte.
///
/// # Safety
///
/// The requirements are those of [`copy_out`].
unsafe fn copy_out_bytes(source: NonNull<u8>, destination: &mut [u8]) {
    for (index, byte) in destination.iter_mut().enumerate() {
        // SAFETY: `index` is less than the number of readable bytes, and every address is aligned
        // for a byte. The caller guarantees that no concurrent write is a data race.
        *byte = unsafe { AtomicU8::from_ptr(source.add(index).as_ptr()) }.load(Ordering::Relaxed);
    }
}

/// Copies `source` to shared memory.
///
/// # Safety
///
/// `source.len()` bytes must be writable at `destination` during the call. All concurrent accesses
/// to them must be atomic, or come from outside this program.
pub(super) unsafe fn copy_in(source: &[u8], destination: NonNull<u8>) {
    let head = destination.align_offset(WORD).min(source.len());
    let (head, rest) = source.split_at(head);
    // SAFETY: `head` is a part of `source`, so the destination has space for it.
    unsafe { copy_in_bytes(head, destination) };
    // SAFETY: the result is at most the end of the writable bytes.
    let mut destination = unsafe { destination.add(head.len()) };
    let (words, tail) = rest.as_chunks::<WORD>();
    for word in words {
        // SAFETY: `WORD` more bytes are writable at `destination`. It is aligned, because `head`
        // ends at the first aligned address unless it is the whole slice. The caller guarantees
        // that no concurrent access is a data race.
        let shared = unsafe { AtomicU64::from_ptr(destination.cast().as_ptr()) };
        shared.store(u64::from_ne_bytes(*word), Ordering::Relaxed);
        // SAFETY: the result is at most the end of the writable bytes.
        destination = unsafe { destination.add(WORD) };
    }
    // SAFETY: `tail` is the rest of `source`.
    unsafe { copy_in_bytes(tail, destination) };
}

/// Copies to shared memory byte by byte.
///
/// # Safety
///
/// The requirements are those of [`copy_in`].
unsafe fn copy_in_bytes(source: &[u8], destination: NonNull<u8>) {
    for (index, byte) in source.iter().enumerate() {
        // SAFETY: `index` is less than the number of writable bytes, and every address is aligned
        // for a byte. The caller guarantees that no concurrent access is a data race.
        let shared = unsafe { AtomicU8::from_ptr(destination.add(index).as_ptr()) };
        shared.store(*byte, Ordering::Relaxed);
    }
}

/// Returns whether `count` words of shared memory are zero.
///
/// # Safety
///
/// The words must be aligned, and the requirements are those of [`copy_out`].
pub(super) unsafe fn is_zero(words: NonNull<u64>, count: usize) -> bool {
    // SAFETY: `index` is less than the number of readable words, which are aligned.
    (0..count).all(|index| unsafe { load_word(words.add(index)) } == 0)
}

/// Loads a word of shared memory.
///
/// # Safety
///
/// The word must be aligned, and the requirements are those of [`copy_out`].
unsafe fn load_word(word: NonNull<u64>) -> u64 {
    // SAFETY: the caller guarantees that the word is aligned and readable, and that no concurrent
    // write is a data race.
    unsafe { AtomicU64::from_ptr(word.as_ptr()) }.load(Ordering::Relaxed)
}

/// These tests use ordinary memory, so Miri can check them.
#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;

    #[test]
    fn copies_are_exact_at_every_alignment_and_length() {
        let pattern: Vec<u8> = (1..=64).collect();
        for offset in 0..WORD {
            for length in 0..40 {
                let mut memory = [0_u8; 64];
                let start = NonNull::from(&mut memory).cast::<u8>();
                let mut copied = vec![0; length];
                // SAFETY: `offset + length` is less than the size of `memory`, 64 bytes, which is
                // not accessed otherwise until both copies are complete.
                unsafe {
                    copy_in(&pattern[..length], start.add(offset));
                    copy_out(start.add(offset), &mut copied);
                }
                assert_eq!(copied, pattern[..length]);
                assert!(memory[..offset].iter().all(|byte| *byte == 0));
                assert_eq!(memory[offset..offset + length], pattern[..length]);
                assert!(memory[offset + length..].iter().all(|byte| *byte == 0));
            }
        }
    }

    /// Miri reports a data race if one of the accesses is not atomic.
    #[test]
    fn concurrent_copies_of_the_same_bytes_never_split_a_word() {
        const ROUNDS: usize = if cfg!(miri) { 20 } else { 10_000 };
        // The range begins and ends within a word.
        const OFFSET: usize = 3;
        const LENGTH: usize = 32;
        let memory = [const { AtomicU64::new(0) }; 5];
        let start = || NonNull::from(&memory).cast::<u8>();
        thread::scope(|scope| {
            for value in [0x11, 0x22] {
                scope.spawn(move || {
                    for _ in 0..ROUNDS {
                        // SAFETY: the range is in `memory`, which has 40 bytes, and all accesses
                        // are copies of the same range.
                        unsafe { copy_in(&[value; LENGTH], start().add(OFFSET)) };
                    }
                });
            }
            for _ in 0..ROUNDS {
                let mut copied = [0; LENGTH];
                // SAFETY: as above.
                unsafe { copy_out(start().add(OFFSET), &mut copied) };
                let (words, _) = copied[WORD - OFFSET..].as_chunks::<WORD>();
                for word in words {
                    assert!([[0; WORD], [0x11; WORD], [0x22; WORD]].contains(word));
                }
            }
        });
    }
}
