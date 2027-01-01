//! The end of the files that the ring server has received.
//!
//! `close` can take as long as the storage does not respond. NFS writes back the data of the file,
//! and FUSE asks its server, even if other processes still have the file open. The ring server has
//! a single thread, and would meanwhile serve no VM of the family.
//!
//! The server therefore closes files through an `io_uring` of its own. The kernel closes a file
//! whose file system has work to do in one of its own threads. The server cannot start threads
//! itself: it is the fork of a process that may have had several, and the locks of the standard
//! library for new threads may never be released in it.

use std::collections::BTreeMap;
use std::io;
use std::os::fd::{AsRawFd, IntoRawFd, OwnedFd};

use io_uring::register::Restriction;
use io_uring::{IoUring, opcode, types};
use kiln_fork::{Branch, Usage};

/// The number of entries of the ring. It also limits the files that the kernel closes at the same
/// time. Further files wait in the kernel.
const ENTRIES: u32 = 64;

/// `IORING_REGISTER_ENABLE_RINGS`: enables a ring.
const ENABLE: u8 = 12;

/// The files that the server no longer uses, but that are still open.
pub(super) struct ClosingFiles {
    /// The ring, or `None` on a host that does not allow one. The server then closes the files
    /// itself. Such a host has no requests for rings either, which contain the files of disks.
    ring: Option<IoUring>,
    /// The branch of the VM of each file, by the number of the request. The kernel can assign the
    /// descriptor of a file again before the request ends.
    branches: BTreeMap<u64, Option<Branch>>,
    /// The number of the next request.
    next_number: u64,
}

impl ClosingFiles {
    /// Creates the ring.
    pub(super) fn new() -> Self {
        let ring = ring().inspect_err(|error| {
            log::debug!("the ring server closes files without io_uring: {error}");
        });
        Self {
            ring: ring.ok(),
            branches: BTreeMap::new(),
            next_number: 0,
        }
    }

    /// Closes the files of a VM of this branch, without waiting for their storage.
    pub(super) fn close(
        &mut self,
        files: impl IntoIterator<Item = OwnedFd>,
        branch: Option<Branch>,
    ) {
        let Some(ring) = &mut self.ring else {
            files.into_iter().for_each(drop);
            return;
        };
        for file in files {
            let number = self.next_number;
            let close = opcode::Close::new(types::Fd(file.as_raw_fd())).build();
            // SAFETY: the entry has no addresses. After the push, the ring owns the descriptor.
            if unsafe { ring.submission().push(&close.user_data(number)) }.is_ok() {
                let _ = file.into_raw_fd();
                self.branches.insert(number, branch);
                self.next_number = number.wrapping_add(1);
            } else {
                // Earlier submissions have failed, and have left the ring full.
                drop(file);
            }
        }
        self.update();
    }

    /// Returns the files that the kernel has not closed yet.
    pub(super) fn usages(&self) -> impl Iterator<Item = Usage> {
        let branches = self.branches.values();
        branches.map(|branch| Usage {
            branch: *branch,
            files: 1,
        })
    }

    /// Passes new requests to the kernel, and takes note of the files that it has closed since the
    /// last call. After an error, for example because of a lack of memory, the requests stay in the
    /// ring until the next call.
    pub(super) fn update(&mut self) {
        let Some(ring) = &mut self.ring else {
            return;
        };
        if !ring.submission().is_empty()
            && let Err(error) = ring.submit()
        {
            log::debug!("the ring server cannot close files yet: {error}");
        }
        for completion in ring.completion() {
            // An error comes from the storage, and the file is closed nevertheless.
            self.branches.remove(&completion.user_data());
        }
    }
}

/// Creates a ring that can only close files.
fn ring() -> io::Result<IoUring> {
    let ring = IoUring::builder().setup_r_disabled().build(ENTRIES)?;
    let mut restrictions = [
        // Some versions of Linux apply the restrictions on registration only if at least one is
        // listed. This one has no effect on an enabled ring.
        Restriction::register_op(ENABLE),
        Restriction::sqe_op(opcode::Close::CODE),
    ];
    let submitter = ring.submitter();
    submitter.register_restrictions(&mut restrictions)?;
    submitter.register_enable_rings()?;
    Ok(ring)
}
