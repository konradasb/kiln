//! A mapping for proofs, and proofs that copies stay within it.

use std::alloc::{Layout, alloc};
use std::mem::ManuallyDrop;

use super::*;

impl Mapping {
    /// Returns a mapping with any content, on the heap. Kani reports each access outside of it. It
    /// must not be dropped, because Kani does not support `munmap`.
    pub(crate) fn on_the_heap(size: ByteSize) -> ManuallyDrop<Self> {
        let length = size.as_usize();
        let layout = Layout::from_size_align(length, PAGE_SIZE).unwrap();
        // SAFETY: the callers only use sizes greater than zero.
        let start = unsafe { alloc(layout) };
        ManuallyDrop::new(Self {
            start: NonNull::new(start).unwrap(),
            length,
            kind: Kind::Private(Pages::Small),
            watch: OnceLock::new(),
        })
    }
}

/// The size of the mapping in the proofs of copies. All alignments relative to a word occur before
/// and after each copy.
const LENGTH: usize = 3 * WORD;

/// The maximum size of a copy in these proofs: bytes before the first aligned word, one word and
/// bytes after it, or two words. Longer copies only repeat the loop over words, which the proofs do
/// not cover.
const MAX_COPY: usize = 2 * WORD;

/// A read copies exactly the requested bytes, or fails if they are not all in the mapping. It
/// accesses nothing else.
#[kani::proof]
#[kani::unwind(17)]
fn a_read_stays_in_the_mapping() {
    let mapping = Mapping::on_the_heap(ByteSize::from_usize(LENGTH));
    let offset: usize = kani::any();
    let size: usize = kani::any_where(|size| *size <= MAX_COPY);
    let mut bytes = [0; MAX_COPY];
    let is_inside = offset <= LENGTH && size <= LENGTH - offset;

    let read = mapping.read(offset, &mut bytes[..size]);
    assert_eq!(read.is_some(), is_inside);
    if is_inside && size > 0 {
        let index: usize = kani::any_where(|index| *index < size);
        // SAFETY: the byte is in the mapping, as `is_inside` says.
        let expected = unsafe { mapping.start.add(offset + index).read() };
        assert_eq!(bytes[index], expected);
    }
    kani::cover!(
        is_inside && size == MAX_COPY && offset % WORD == 1,
        "a long copy"
    );
    kani::cover!(!is_inside, "a refused read");
}

/// A write changes exactly the requested bytes, or nothing if they are not all in the mapping.
#[kani::proof]
#[kani::unwind(17)]
fn a_write_stays_in_the_mapping() {
    let mapping = Mapping::on_the_heap(ByteSize::from_usize(LENGTH));
    let offset: usize = kani::any();
    let bytes: [u8; MAX_COPY] = kani::any();
    let size: usize = kani::any_where(|size| *size <= MAX_COPY);
    let is_inside = offset <= LENGTH && size <= LENGTH - offset;
    let watched: usize = kani::any_where(|watched| *watched < LENGTH);
    // SAFETY: the byte is in the mapping.
    let read_watched = || unsafe { mapping.start.add(watched).read() };
    let before = read_watched();

    assert_eq!(mapping.write(offset, &bytes[..size]).is_some(), is_inside);
    let is_written = is_inside && (offset..offset + size).contains(&watched);
    let expected = if is_written {
        bytes[watched - offset]
    } else {
        before
    };
    assert_eq!(read_watched(), expected);
    kani::cover!(is_written && size == MAX_COPY, "a byte of a long copy");
    kani::cover!(!is_inside, "a refused write");
}
