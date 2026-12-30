//! The memory of an `io_uring`, which this process shares with the kernel.
//!
//! An `io_uring` has two queues: the process submits requests in one, and the kernel returns their
//! results in the other. The `io-uring` crate has an implementation, but it cannot exclude the
//! memory of a ring that another process has created from forks. A forked VM would then keep the
//! ring of its parent, and the files of its disk, open.
//!
//! The kernel is trusted, but all positions from the description of a ring are checked, because the
//! description can come from another process.

use std::io::{self, ErrorKind};
use std::mem::size_of;
use std::ops::Range;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicU32, Ordering};

use io_uring::{opcode, squeue};
use libc::{c_long, c_void, off_t};
use zerocopy::{FromBytes, Immutable, IntoBytes};

use super::entry::{Entry, registered};
use crate::disk_file::DiskFile;

/// The position of both queues in the file of a ring, `IORING_OFF_SQ_RING`.
const QUEUES: off_t = 0;

/// The position of the array of requests in the file of a ring, `IORING_OFF_SQES`.
const REQUESTS: off_t = 0x1000_0000;

/// `IORING_FEAT_SINGLE_MMAP`: both queues are in one mapping. Linux has it since version 5.4.
const HAS_ONE_MAPPING: u32 = 1 << 0;

/// The maximum number of hints in flight. A ring needs this number of entries in addition to those
/// for requests.
pub(crate) const MAX_HINTS: u16 = 8;

/// The user data of all hints. Requests have the index of a slot instead.
const HINT: u64 = u64::MAX;

/// The description of a ring from the kernel, `struct io_uring_params`.
#[derive(Clone, Copy, Debug, Default, FromBytes, Immutable, IntoBytes)]
#[repr(C)]
pub(crate) struct RingDescription {
    /// The number of entries of the submission queue.
    submission_count: u32,
    /// The number of entries of the completion queue.
    completion_count: u32,
    /// The options of the ring.
    flags: u32,
    /// The settings of a polling thread, which Kiln does not use.
    polling: [u32; 2],
    /// The features of the kernel.
    features: u32,
    /// A ring with which this one shares its threads, and reserved fields.
    others: [u32; 4],
    /// The layout of the submission queue.
    submission: SubmissionLayout,
    /// The layout of the completion queue.
    completion: CompletionLayout,
}

impl RingDescription {
    /// Returns the description for a new ring with these options, which the kernel completes.
    pub(crate) fn with_flags(flags: u32) -> Self {
        Self {
            flags,
            ..Self::default()
        }
    }
}

/// The offsets of the parts of a submission queue, `struct io_sqring_offsets`.
#[derive(Clone, Copy, Debug, Default, FromBytes, Immutable, IntoBytes)]
#[repr(C)]
struct SubmissionLayout {
    /// The number of entries that the kernel has consumed.
    head: u32,
    /// The number of entries that this process has added.
    tail: u32,
    /// The mask for the index of an entry.
    mask: u32,
    /// The number of entries.
    count: u32,
    /// The flags of the kernel.
    flags: u32,
    /// The number of dropped entries.
    dropped: u32,
    /// The array with the index of the request of each entry.
    indices: u32,
    /// Reserved.
    reserved: [u32; 3],
}

/// The offsets of the parts of a completion queue, `struct io_cqring_offsets`.
#[derive(Clone, Copy, Debug, Default, FromBytes, Immutable, IntoBytes)]
#[repr(C)]
struct CompletionLayout {
    /// The number of entries that this process has consumed.
    head: u32,
    /// The number of entries that the kernel has added.
    tail: u32,
    /// The mask for the index of an entry.
    mask: u32,
    /// The number of entries.
    count: u32,
    /// The number of lost entries.
    overflow: u32,
    /// The array of entries.
    entries: u32,
    /// The flags of this process.
    flags: u32,
    /// Reserved.
    reserved: [u32; 3],
}

/// The result of a request, `struct io_uring_cqe`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(C)]
pub(crate) struct Completion {
    /// The user data of the request.
    pub(crate) user_data: u64,
    /// The number of bytes, or a negative error number.
    pub(crate) result: i32,
    /// The flags of the kernel.
    flags: u32,
}

impl Completion {
    /// Returns the number of bytes, or the error.
    pub(crate) fn outcome(&self) -> io::Result<u32> {
        // A negative result is an error number.
        u32::try_from(self.result)
            .map_err(|_| io::Error::from_raw_os_error(self.result.saturating_neg()))
    }
}

/// The queues of a ring. A forked process does not inherit their memory.
#[derive(Debug)]
pub(crate) struct KernelQueues {
    /// The ring.
    file: OwnedFd,
    /// The memory with both queues.
    queues: Mapping,
    /// The array of requests.
    requests: Mapping,
    /// The layout, whose offsets are valid for `queues`.
    description: RingDescription,
    /// The number of entries that this process has added to the submission queue.
    submitted: u32,
    /// The number of entries that this process has taken from the completion queue.
    taken: u32,
    /// The number of hints in flight. A hint can outlive the session of a driver, because it has no
    /// address.
    hints: u16,
}

impl KernelQueues {
    /// Maps the memory of a ring.
    ///
    /// # Errors
    ///
    /// Fails if the description does not match the ring, or if the host cannot map the memory.
    pub(crate) fn map(file: OwnedFd, description: RingDescription) -> io::Result<Self> {
        let invalid = || io::Error::from(ErrorKind::InvalidData);
        let (submission, completion) = (description.submission, description.completion);
        let (requests, results) = (description.submission_count, description.completion_count);
        let has_valid_counts = requests.is_power_of_two() && results.is_power_of_two();
        if description.features & HAS_ONE_MAPPING == 0 || !has_valid_counts {
            return Err(invalid());
        }
        let indices = end_of_array(submission.indices, requests, size_of::<u32>());
        let entries = end_of_array(completion.entries, results, size_of::<Completion>());
        let size = indices.zip(entries).ok_or_else(invalid)?;
        let size = size.0.max(size.1);
        let words = [
            submission.head,
            submission.tail,
            completion.head,
            completion.tail,
        ];
        let are_words_valid = words
            .into_iter()
            .chain([submission.indices, completion.entries])
            .all(|offset| {
                offset % 4 == 0 && end_of_array(offset, 1, 4).is_some_and(|end| end <= size)
            });
        if !are_words_valid || completion.entries % 8 != 0 {
            return Err(invalid());
        }
        let queues = Mapping::new(file.as_fd(), QUEUES, size)?;
        let request_size = end_of_array(0, requests, size_of::<squeue::Entry>());
        let request_size = request_size.ok_or_else(invalid)?;
        let mapped = Self {
            requests: Mapping::new(file.as_fd(), REQUESTS, request_size)?,
            file,
            queues,
            description,
            submitted: 0,
            taken: 0,
            hints: 0,
        };
        // Entry N always refers to request N.
        for index in 0..requests {
            mapped
                .word(element(submission.indices, index, size_of::<u32>()))
                .store(index, Ordering::Relaxed);
        }
        Ok(mapped)
    }

    /// Returns the number of requests that the kernel has not accepted yet.
    fn waiting(&self) -> u32 {
        let head = self.word(position(self.description.submission.head));
        self.submitted.wrapping_sub(head.load(Ordering::Acquire))
    }

    /// Returns whether the kernel has not accepted all requests yet.
    pub(crate) fn has_waiting(&self) -> bool {
        self.waiting() != 0
    }

    /// Adds a request, which the kernel receives with the next [`Self::submit`]. Returns false if
    /// there is no space.
    ///
    /// # Safety
    ///
    /// All addresses in the entry must be valid for the operation until its completion.
    pub(crate) unsafe fn push(&mut self, entry: &Entry) -> bool {
        let count = self.description.submission_count;
        if self.waiting() >= count {
            return false;
        }
        let index = self.submitted & count.wrapping_sub(1);
        let slot = element(0, index, size_of::<squeue::Entry>());
        let slot = self.requests.at::<squeue::Entry>(slot);
        // SAFETY: the index is below the number of requests, for which the mapping has space. The
        // kernel does not read this request, because it has consumed the previous one with the same
        // index. `squeue::Entry` has the layout of the kernel, and its alignment of 8 bytes.
        unsafe { slot.write(entry.0.clone()) };
        self.submitted = self.submitted.wrapping_add(1);
        let tail = self.word(position(self.description.submission.tail));
        // The kernel must see the request before the new end of the queue.
        tail.store(self.submitted, Ordering::Release);
        true
    }

    /// Adds a hint that a range of a file will be read soon, which the kernel receives with the
    /// next [`Self::submit`]. The hint is dropped if too many others are in flight.
    pub(crate) fn push_hint(&mut self, file: DiskFile, positions: &Range<u64>) {
        let size = positions.end.saturating_sub(positions.start);
        let Ok(size) = off_t::try_from(size) else {
            return;
        };
        if self.hints >= MAX_HINTS {
            return;
        }
        let hint = opcode::Fadvise::new(registered(file), size, libc::POSIX_FADV_WILLNEED);
        let hint = hint.offset(positions.start).build().user_data(HINT);
        // SAFETY: the entry contains no address.
        if unsafe { self.push(&Entry(hint)) } {
            self.hints = self.hints.saturating_add(1);
        }
    }

    /// Returns the number of hints in flight.
    #[cfg(test)]
    pub(crate) fn hint_count(&self) -> u16 {
        self.hints
    }

    /// Passes all waiting requests to the kernel.
    ///
    /// # Errors
    ///
    /// Fails if the kernel cannot accept requests now.
    pub(crate) fn submit(&self) -> io::Result<()> {
        // SAFETY: the call has no pointers to memory of this process. The requests were added with
        // `push`, whose caller guarantees that their addresses are valid.
        let result = unsafe {
            libc::syscall(
                libc::SYS_io_uring_enter,
                self.file.as_raw_fd(),
                self.waiting(),
                0,
                0,
                ptr::null::<c_void>(),
                0,
            )
        };
        check(result).map(drop)
    }

    /// Takes the next result of a request. The results of hints are dropped.
    pub(crate) fn next_completion(&mut self) -> Option<Completion> {
        loop {
            let completion = self.next_result()?;
            if completion.user_data != HINT {
                return Some(completion);
            }
            self.hints = self.hints.saturating_sub(1);
        }
    }

    /// Takes the next result.
    fn next_result(&mut self) -> Option<Completion> {
        let layout = self.description.completion;
        // The kernel writes the result before the new end of the queue.
        if self.word(position(layout.tail)).load(Ordering::Acquire) == self.taken {
            return None;
        }
        let index = self.taken & self.description.completion_count.wrapping_sub(1);
        let entry = element(layout.entries, index, size_of::<Completion>());
        // SAFETY: the index is below the number of results, for which the mapping has space. The
        // array is aligned to 8 bytes, and the kernel does not change the entry until `head` passes
        // it.
        let completion = unsafe { self.queues.at::<Completion>(entry).read() };
        self.taken = self.taken.wrapping_add(1);
        self.word(position(layout.head))
            .store(self.taken, Ordering::Release);
        Some(completion)
    }

    /// Returns a word in the memory of the queues, at an offset that [`Self::map`] has checked.
    fn word(&self, offset: usize) -> &AtomicU32 {
        // SAFETY: the word is within the mapping and aligned, and the kernel accesses it only
        // atomically.
        unsafe { AtomicU32::from_ptr(self.queues.at(offset)) }
    }
}

impl AsFd for KernelQueues {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }
}

/// A shared mapping of a part of a ring, which forked processes do not inherit.
#[derive(Debug)]
struct Mapping {
    /// The start.
    start: NonNull<c_void>,
    /// The size in bytes.
    size: usize,
}

// SAFETY: the mapping belongs to the process and not to a thread. `KernelQueues` changes the memory
// only through `&mut self` or atomically.
unsafe impl Send for Mapping {}
// SAFETY: as above.
unsafe impl Sync for Mapping {}

impl Mapping {
    /// Maps a part of a ring.
    fn new(file: BorrowedFd<'_>, offset: off_t, size: usize) -> io::Result<Self> {
        let protection = libc::PROT_READ | libc::PROT_WRITE;
        let flags = libc::MAP_SHARED | libc::MAP_POPULATE;
        // SAFETY: the kernel chooses an unused address.
        let start = unsafe {
            libc::mmap(
                ptr::null_mut(),
                size,
                protection,
                flags,
                file.as_raw_fd(),
                offset,
            )
        };
        if start == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        let start = NonNull::new(start).ok_or(ErrorKind::InvalidData)?;
        let mapping = Self { start, size };
        // SAFETY: the range is the new mapping. The advice affects only forked processes, which do
        // not use the ring.
        let result = unsafe { libc::madvise(start.as_ptr(), size, libc::MADV_DONTFORK) };
        check(result.into())?;
        Ok(mapping)
    }

    /// Returns the address at an offset, which must be within the mapping.
    fn at<T>(&self, offset: usize) -> *mut T {
        debug_assert!(offset < self.size, "{offset} is outside of the mapping");
        // An address outside would still not be dereferenced: all callers check their offsets.
        self.start.as_ptr().wrapping_byte_add(offset).cast()
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: the mapping belongs to this value, and no reference to it exists any more.
        unsafe { libc::munmap(self.start.as_ptr(), self.size) };
    }
}

/// Returns an offset or an index as `usize`, which is always possible on 64-bit hosts.
fn position(value: u32) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}

/// Returns the offset of an element of an array that starts at `start`.
fn element(start: u32, index: u32, size: usize) -> usize {
    position(index)
        .saturating_mul(size)
        .saturating_add(position(start))
}

/// Returns the offset of the end of an array, or `None` if it is not representable.
fn end_of_array(start: u32, count: u32, size: usize) -> Option<usize> {
    position(count)
        .checked_mul(size)?
        .checked_add(position(start))
}

/// Returns the result of a system call, or its error.
fn check(result: c_long) -> io::Result<c_long> {
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use rustix::fs::{MemfdFlags, ftruncate, memfd_create};

    use super::*;

    /// A change of the description of a valid ring.
    type Change = fn(&mut RingDescription);

    /// Maps a file in place of a ring, with 4 requests at 0x40 and 4 results at 0x80.
    fn map_with(change: Change) -> io::Result<KernelQueues> {
        let mut description = RingDescription {
            submission_count: 4,
            completion_count: 4,
            features: HAS_ONE_MAPPING,
            submission: SubmissionLayout {
                head: 0,
                tail: 4,
                indices: 0x40,
                ..SubmissionLayout::default()
            },
            completion: CompletionLayout {
                head: 8,
                tail: 12,
                entries: 0x80,
                ..CompletionLayout::default()
            },
            ..RingDescription::default()
        };
        change(&mut description);
        let file = memfd_create("ring", MemfdFlags::CLOEXEC)?;
        ftruncate(&file, 0x1000)?;
        KernelQueues::map(file, description)
    }

    #[test]
    fn positions_outside_the_queues_are_refused() {
        map_with(|_| {}).unwrap();
        let changes: [Change; 9] = [
            |description| description.features = 0,
            |description| description.submission_count = 3,
            |description| description.completion_count = 0,
            // The end of the results.
            |description| description.submission.head = 0x80 + 4 * 16,
            |description| description.completion.tail = u32::MAX - 3,
            // Positions between two words.
            |description| description.submission.tail = 2,
            |description| description.completion.head = 9,
            |description| description.submission.indices = 0x42,
            |description| description.completion.entries = 0x84,
        ];
        for change in changes {
            let error = map_with(change).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidData, "{error}");
        }
    }
}
