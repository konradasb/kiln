//! Calls of the Mach kernel on the address space of this process.
//!
//! The kernel can map the same memory twice with copy-on-write, and describe the origin of the
//! pages. The interface of Unix has neither. A sandbox does not restrict these calls, because they
//! only affect this process.

use std::io;
use std::ops::Range;
use std::ptr::{self, NonNull};

use kiln_fork::port_channel::SendRight;
use libc::{
    VM_PROT_READ, VM_PROT_WRITE, boolean_t, c_int, kern_return_t, mach_port_t, vm_inherit_t,
    vm_prot_t,
};

/// `VM_FLAGS_ANYWHERE`: the kernel chooses the address.
const ANYWHERE: c_int = 1;

/// `VM_FLAGS_OVERWRITE`: the new mapping replaces the one at the same address.
const OVERWRITE: c_int = 0x4000;

/// `MAP_MEM_VM_COPY`: a memory entry refers to a copy-on-write copy of a range.
const COPY_OF_RANGE: vm_prot_t = 0x0020_0000;

/// `VM_REGION_EXTENDED_INFO`, the kind of description that [`Description`] holds.
const EXTENDED: c_int = 13;

/// `KERN_INVALID_ADDRESS`, which means here that no region follows.
const INVALID_ADDRESS: kern_return_t = 1;

/// `KERN_NO_SPACE`
const NO_SPACE: kern_return_t = 3;

/// `KERN_RESOURCE_SHORTAGE`
const RESOURCE_SHORTAGE: kern_return_t = 6;

/// The description of a region: `vm_region_extended_info`.
#[repr(C)]
#[derive(Debug, Default)]
struct Description {
    /// The permitted accesses.
    protection: vm_prot_t,
    /// The purpose, for tools.
    user_tag: u32,
    /// The number of pages in memory.
    pages_resident: u32,
    /// The number of pages that another mapping shared before.
    pages_shared_now_private: u32,
    /// The number of pages in swap space.
    pages_swapped_out: u32,
    /// The number of changed pages.
    pages_dirtied: u32,
    /// The number of references to the memory.
    ref_count: u32,
    /// The number of memory objects below that of the region.
    shadow_depth: u16,
    /// Whether some of the pages are from a file.
    external_pager: u8,
    /// How the region is shared.
    share_mode: u8,
    /// The number of pages that can be reused.
    pages_reusable: u32,
}

/// The size of a [`Description`] in the unit of the kernel.
const DESCRIPTION_SIZE: u32 = 9;

const _: () = assert!(size_of::<Description>() == 9 * size_of::<u32>());

// SAFETY: these are the declarations in `mach/mach_init.h` and `mach/mach_vm.h`.
unsafe extern "C" {
    static mach_task_self_: mach_port_t;

    fn mach_vm_remap(
        target_task: mach_port_t,
        target_address: *mut u64,
        size: u64,
        mask: u64,
        flags: c_int,
        source_task: mach_port_t,
        source_address: u64,
        copy: boolean_t,
        current_protection: *mut vm_prot_t,
        maximum_protection: *mut vm_prot_t,
        inheritance: vm_inherit_t,
    ) -> kern_return_t;

    fn mach_make_memory_entry_64(
        target_task: mach_port_t,
        size: *mut u64,
        offset: u64,
        permission: vm_prot_t,
        entry: *mut mach_port_t,
        parent_entry: mach_port_t,
    ) -> kern_return_t;

    fn mach_vm_map(
        target_task: mach_port_t,
        address: *mut u64,
        size: u64,
        mask: u64,
        flags: c_int,
        object: mach_port_t,
        offset: u64,
        copy: boolean_t,
        current_protection: vm_prot_t,
        maximum_protection: vm_prot_t,
        inheritance: vm_inherit_t,
    ) -> kern_return_t;

    fn mach_vm_region(
        target_task: mach_port_t,
        address: *mut u64,
        size: *mut u64,
        flavour: c_int,
        info: *mut Description,
        info_size: *mut u32,
        object_name: *mut mach_port_t,
    ) -> kern_return_t;
}

/// Returns the port of this process.
fn this_task() -> mach_port_t {
    // SAFETY: the C library sets the variable before `main`, and never changes it.
    unsafe { mach_task_self_ }
}

/// Maps a copy-on-write copy of `length` bytes from `start` at a new address. Later writes to
/// either range do not appear in the other one, also those of a guest that has the range as its
/// memory. The caller must unmap the copy.
///
/// # Errors
///
/// Fails if the range is not mapped, or if the host has too little memory.
pub(crate) fn frozen_copy(start: NonNull<u8>, length: usize) -> io::Result<Option<NonNull<u8>>> {
    // SAFETY: the kernel chooses a range without other mappings.
    let address = unsafe { copy_to(0, ANYWHERE, start, length) }?;
    let address = usize::try_from(address).map_err(io::Error::other)?;
    let copy = NonNull::new(ptr::with_exposed_provenance_mut(address));
    copy.map(Some)
        .ok_or_else(|| io::ErrorKind::OutOfMemory.into())
}

/// Replaces the mapping of `length` bytes from `start` by a copy-on-write copy of the memory at
/// `source`.
///
/// # Errors
///
/// Fails if the source is not mapped, or if the host has too little memory.
///
/// # Safety
///
/// The caller must own the range, and no code may rely on its content.
pub(super) unsafe fn replace_with_copy(
    start: NonNull<u8>,
    length: usize,
    source: NonNull<u8>,
) -> io::Result<()> {
    let address = u64::try_from(start.as_ptr().addr()).map_err(io::Error::other)?;
    // SAFETY: the caller owns the range that the copy replaces.
    unsafe { copy_to(address, OVERWRITE, source, length) }?;
    Ok(())
}

/// Maps a copy-on-write copy of the memory at `source`, and returns its address. The flags decide
/// whether the kernel uses `address`.
///
/// # Safety
///
/// If the flags contain [`OVERWRITE`], the caller must own the range at `address`, and no code may
/// rely on its content.
unsafe fn copy_to(
    mut address: u64,
    flags: c_int,
    source: NonNull<u8>,
    length: usize,
) -> io::Result<u64> {
    let source = u64::try_from(source.as_ptr().addr()).map_err(io::Error::other)?;
    let size = u64::try_from(length).map_err(io::Error::other)?;
    let mut protection = [0; 2];
    let [current, maximum] = &mut protection;
    // SAFETY: the kernel checks that the source is mapped, and the source keeps its content. The
    // caller guarantees the conditions for the target. All pointers refer to variables of this
    // function.
    let result = unsafe {
        mach_vm_remap(
            this_task(),
            &raw mut address,
            size,
            0,
            flags,
            this_task(),
            source,
            1,
            current,
            maximum,
            libc::VM_INHERIT_NONE.unsigned_abs(),
        )
    };
    check(result)?;
    Ok(address)
}

/// Returns the right to map a copy-on-write copy of `length` bytes from `start`, also in another
/// process. Later writes to the range do not appear in the copy. All mappings of the right refer to
/// the same copy.
///
/// # Errors
///
/// Fails if the range is not mapped, or if the host has too little memory.
pub(crate) fn right_to_copy(start: NonNull<u8>, length: usize) -> io::Result<SendRight> {
    let source = u64::try_from(start.as_ptr().addr()).map_err(io::Error::other)?;
    let wanted = u64::try_from(length).map_err(io::Error::other)?;
    let mut size = wanted;
    let mut entry = 0;
    let access = COPY_OF_RANGE | VM_PROT_READ | VM_PROT_WRITE;
    // SAFETY: the kernel checks that the range is mapped, and writes one size and one name.
    let result = unsafe {
        mach_make_memory_entry_64(
            this_task(),
            &raw mut size,
            source,
            access,
            &raw mut entry,
            0,
        )
    };
    check(result)?;
    // SAFETY: the kernel has created the right for this process.
    let right = unsafe { SendRight::from_name(entry) };
    if size < wanted {
        return Err(io::Error::other("the kernel copied only a part"));
    }
    Ok(right)
}

/// Replaces the mapping of `length` bytes from `start` by the memory of a [`right_to_copy`].
/// Children of this process inherit it as copy-on-write memory.
///
/// # Errors
///
/// Fails without an effect if the right does not refer to this much memory.
///
/// # Safety
///
/// The caller must own the range, and no code may rely on its content.
pub(crate) unsafe fn map_copy(
    start: NonNull<u8>,
    length: usize,
    copy: &SendRight,
) -> io::Result<()> {
    let first = u64::try_from(start.as_ptr().addr()).map_err(io::Error::other)?;
    let size = u64::try_from(length).map_err(io::Error::other)?;
    let mut address = first;
    let access = VM_PROT_READ | VM_PROT_WRITE;
    // SAFETY: the caller owns the range that this mapping replaces. The kernel checks the size of
    // the memory behind the right.
    let result = unsafe {
        mach_vm_map(
            this_task(),
            &raw mut address,
            size,
            0,
            OVERWRITE,
            copy.name(),
            0,
            0,
            access,
            access,
            libc::VM_INHERIT_COPY.unsigned_abs(),
        )
    };
    check(result)
}

/// Returns the parts of a mapped range that contain pages of files, in ascending order. Returns
/// `None` if they are unknown.
pub(crate) fn file_ranges(range: &Range<usize>) -> Option<Vec<Range<usize>>> {
    let mut ranges = Vec::new();
    let mut next = u64::try_from(range.start).ok()?;
    let end = u64::try_from(range.end).ok()?;
    while next < end {
        let mut start = next;
        let mut size = 0;
        let mut description = Description::default();
        let mut description_size = DESCRIPTION_SIZE;
        let mut object = 0;
        // SAFETY: the kernel writes at most `description_size` words to the description. All
        // pointers refer to variables of this function.
        let result = unsafe {
            mach_vm_region(
                this_task(),
                &raw mut start,
                &raw mut size,
                EXTENDED,
                &raw mut description,
                &raw mut description_size,
                &raw mut object,
            )
        };
        if result == INVALID_ADDRESS {
            break;
        }
        check(result).ok()?;
        let region_end = start.checked_add(size).filter(|end| *end > next)?;
        if description.external_pager != 0 && start < end {
            let first = usize::try_from(start.max(next)).ok()?;
            ranges.push(first..usize::try_from(region_end.min(end)).ok()?);
        }
        next = region_end;
    }
    Some(ranges)
}

/// Converts the result of a call.
fn check(result: kern_return_t) -> io::Result<()> {
    match result {
        0 => Ok(()),
        NO_SPACE | RESOURCE_SHORTAGE => Err(io::ErrorKind::OutOfMemory.into()),
        _ => Err(io::Error::other(format!("Mach error {result}"))),
    }
}
