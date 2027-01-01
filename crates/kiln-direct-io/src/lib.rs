//! Direct I/O to the files of a disk, without the page cache of the host.
//!
//! Linux transfers the data of a file with `O_DIRECT` between the storage and the memory of the
//! process. In exchange, the kernel requires aligned positions, sizes and addresses. A guest can
//! send any request, so each one needs a check, and possibly a detour through an aligned buffer.
//!
//! This crate contains the parts that need neither a device nor `io_uring`: the alignment of a file
//! ([`Alignment`]), the division of a request into aligned transfers ([`BlockTransfer`]), the
//! order of writes to the same block ([`BlockClaims`]), and reads and writes of metadata
//! ([`read_exact_at`], [`write_all_at`]). `kiln-block` executes the requests of the guest.

#![forbid(unsafe_code)]

mod aligned_buffer;
mod alignment;
mod block_claims;
mod synchronization;
mod transfer;

pub use aligned_buffer::{AlignedBuffer, read_exact_at, read_exact_with, write_all_at};
pub use alignment::{Alignment, AlignmentError, PageCache};
pub use block_claims::{BlockClaim, BlockClaims};
pub use transfer::{BlockTransfer, Segment};
