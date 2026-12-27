//! Coherence of the instruction caches with written memory.
//!
//! An aarch64 processor can execute old instructions after a write to their memory, until the
//! caches are maintained. A guest does this for its own writes, but it does not know about writes
//! by Kiln. The caches of x86-64 processors are always coherent.

use std::ptr::NonNull;

/// The distance between the maintained addresses, which is the size of an instruction. No cache
/// line is shorter.
#[cfg(target_arch = "aarch64")]
const STEP: usize = 4;

/// Makes instructions that were written to `length` bytes at `start` visible to all processors.
///
/// # Safety
///
/// The range must be mapped.
#[cfg(target_arch = "aarch64")]
pub(super) unsafe fn synchronise(start: NonNull<u8>, length: usize) {
    use std::arch::asm;

    let addresses = || (0..length).step_by(STEP).chain(length.checked_sub(1));
    for offset in addresses() {
        // SAFETY: the caller guarantees that the address is mapped. Linux allows programs to clean
        // the data cache, which does not change the memory.
        unsafe {
            let address = start.add(offset).as_ptr();
            asm!("dc cvau, {address}", address = in(reg) address, options(nostack, preserves_flags));
        }
    }
    // SAFETY: a barrier has no other effect.
    unsafe { asm!("dsb ish", options(nostack, preserves_flags)) };
    for offset in addresses() {
        // SAFETY: as above, for the instruction cache.
        unsafe {
            let address = start.add(offset).as_ptr();
            asm!("ic ivau, {address}", address = in(reg) address, options(nostack, preserves_flags));
        }
    }
    // SAFETY: a barrier has no other effect.
    unsafe { asm!("dsb ish", "isb", options(nostack, preserves_flags)) };
}

/// Makes instructions that were written to `length` bytes at `start` visible to all processors.
/// This is always the case on x86-64.
///
/// # Safety
///
/// The range must be mapped, as on aarch64.
#[cfg(target_arch = "x86_64")]
pub(super) unsafe fn synchronise(_start: NonNull<u8>, _length: usize) {}
