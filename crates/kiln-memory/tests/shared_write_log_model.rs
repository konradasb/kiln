//! A model of the write log of another process during a copy of the memory, checked with loom.
//!
//! A migration repeatedly takes the log and copies the logged pages while a vhost-user back end
//! writes. The back end can end between a write and its entry in the log, after which all pages
//! count as written. After the last pass, the copy must have the content of the memory.
//!
//! ```bash
//! RUSTFLAGS="--cfg loom" cargo test -p kiln-memory --test shared_write_log_model
//! ```
#![cfg(loom)]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

// `rustfmt` formats these files as a part of the library. From here, it would not find their tests.
#[rustfmt::skip]
#[path = "../src/shared_write_log.rs"]
#[expect(
    dead_code,
    unreachable_pub,
    reason = "the model uses only a part of the included file"
)]
mod shared_write_log;
#[rustfmt::skip]
#[path = "../src/written_pages.rs"]
#[expect(dead_code, reason = "the model uses only the constants")]
mod written_pages;

use std::iter;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use kiln_memory::{MemoryError, RamRange};
use kiln_model_checking::{Exploration, Mistake};
use kiln_units::{ByteSize, GuestAddress};
use loom::sync::atomic::AtomicU8;
use loom::thread;

use crate::shared_write_log::SharedWriteLog;
use crate::synchronization::AtomicU64;

/// The primitives of loom, in place of `src/synchronization.rs`.
mod synchronization {
    pub(crate) use kiln_model_checking::{AtomicU64, SwappedBool as AtomicBool};
}

/// The file of the log, in place of `src/host.rs`. The model uses only the mapping.
mod host {
    use std::fs::File;
    use std::io;

    use kiln_units::ByteSize;

    use crate::mapping::Pages;

    pub(crate) fn create_memory_file(_: &str, _: ByteSize, _: Pages) -> io::Result<File> {
        File::open("/dev/null")
    }
}

/// A mapping of the first word of the log, in place of `src/mapping.rs`.
mod mapping {
    use std::cell::RefCell;
    use std::fs::File;
    use std::io;
    use std::sync::Arc;

    use kiln_units::ByteSize;

    use crate::synchronization::AtomicU64;

    thread_local! {
        /// The word of the newest log, for the back end. Loom runs all threads of a model on the
        /// thread of the test.
        static NEWEST: RefCell<Option<Arc<AtomicU64>>> = const { RefCell::new(None) };
    }

    /// The size of the pages.
    pub(crate) enum Pages {
        /// The pages of the log.
        Small,
    }

    /// The content of a mapping.
    #[expect(dead_code, reason = "the model has no content")]
    pub(crate) enum Source<'file> {
        /// A file.
        File {
            /// The file.
            file: &'file File,
            /// The position in the file.
            offset: u64,
            /// The size of the pages.
            pages: Pages,
        },
    }

    /// A mapping.
    #[derive(Debug)]
    pub(crate) struct Mapping(Arc<AtomicU64>);

    #[expect(
        clippy::unnecessary_wraps,
        reason = "the signatures are those of the production code"
    )]
    impl Mapping {
        pub(crate) fn new(_: Source<'_>, _: ByteSize) -> io::Result<Self> {
            let word = Arc::new(AtomicU64::new(0));
            NEWEST.set(Some(Arc::clone(&word)));
            Ok(Self(word))
        }

        #[expect(clippy::unused_self, reason = "the production code has a method")]
        pub(crate) fn advise(&self) -> io::Result<()> {
            Ok(())
        }

        pub(crate) fn atomic_u64<T>(
            &self,
            offset: usize,
            access: impl FnOnce(&AtomicU64) -> T,
        ) -> Option<T> {
            (offset == 0).then(|| access(&self.0))
        }
    }

    /// Returns the word of the newest log, as the back end maps it.
    pub(crate) fn take_newest() -> Arc<AtomicU64> {
        NEWEST.take().unwrap()
    }
}

/// Two pages of guest memory, of which the model has one byte each.
struct Memory {
    /// The content. Writes to guest memory have no ordering, so these atomics make no mistakes.
    bytes: [AtomicU8; 2],
    /// The log.
    log: SharedWriteLog,
}

impl Memory {
    /// The address range.
    const RANGE: RamRange = RamRange {
        start: GuestAddress::new(0),
        size: ByteSize::from_kib(8),
    };

    /// Copies the pages that were written since the last pass.
    fn copy_to(&self, copy: &mut [u8; 2]) {
        let mut marked = [0];
        self.log.take().add_to(Self::RANGE, &mut marked);
        for (page, byte) in copy.iter_mut().enumerate() {
            if marked[0] & 1 << page != 0 {
                *byte = self.bytes[page].load(Ordering::Relaxed);
            }
        }
    }

    /// Returns the content.
    fn content(&self) -> [u8; 2] {
        [&self.bytes[0], &self.bytes[1]].map(|byte| byte.load(Ordering::Relaxed))
    }
}

/// Copies the memory in two passes while a back end writes to it twice. Returns whether the copy
/// lacks a write. If the back end is lost, its last write has no entry in the log.
fn lacks_write(is_lost: bool) -> bool {
    let log: Result<_, MemoryError> = SharedWriteLog::for_ranges(iter::once(Memory::RANGE));
    let memory = Arc::new(Memory {
        bytes: [AtomicU8::new(0), AtomicU8::new(0)],
        log: log.unwrap(),
    });
    let word = mapping::take_newest();
    let back_end = {
        let memory = Arc::clone(&memory);
        thread::spawn(move || write(&memory, &word, is_lost))
    };
    let mut copy = [0; 2];
    memory.copy_to(&mut copy);
    memory.copy_to(&mut copy);
    back_end.join().unwrap();
    memory.copy_to(&mut copy);
    copy != memory.content()
}

/// Writes to both pages for the device, and twice to the first one.
fn write(memory: &Memory, word: &AtomicU64, is_lost: bool) {
    for (page, value) in [(0, 1), (1, 2), (0, 3)] {
        memory.bytes[page].store(value, Ordering::Relaxed);
        if is_lost && value == 3 {
            memory.log.count_all_as_written();
        } else {
            word.fetch_or(1 << page, Ordering::Release);
        }
    }
}

#[test]
fn a_copy_during_writes_of_a_back_end_lacks_none_of_them() {
    let all = Exploration::default();
    let relaxed = all.with(Mistake::RelaxedOrderings);
    for is_lost in [false, true] {
        assert!(!all.can_happen(move || lacks_write(is_lost)));
        assert!(relaxed.can_happen(move || lacks_write(is_lost)));
    }
}
