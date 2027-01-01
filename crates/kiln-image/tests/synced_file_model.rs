//! A model of the syncs of an open file that the guest and the VMM share, checked with loom.
//!
//! The host has lost data before the first sync, and reports this to one sync. The guest must learn
//! of it, and the VMM must learn of it as soon as no flush of the guest is in flight. The guest
//! must not wait forever, and a flush executes a single sync.
//!
//! ```bash
//! RUSTFLAGS="--cfg loom" cargo test -p kiln-image --test synced_file_model
//! ```
#![cfg(loom)]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

#[path = "../src/synced_file.rs"]
#[expect(
    dead_code,
    unreachable_pub,
    reason = "the library exports the included file"
)]
mod synced_file;

use std::fs::File;
use std::io;
use std::sync::Arc;

use kiln_model_checking::{Event, Exploration, Mistake};
use loom::sync::Mutex;
use loom::thread;

use crate::synced_file::{FlushState, SyncedFile};

/// The primitives of loom, in place of `src/synchronization.rs`.
mod synchronization {
    pub(crate) use kiln_model_checking::{AtomicBool, Condvar, Event};
    pub(crate) use loom::sync::{Mutex, MutexGuard};
}

/// The host, which reports lost data to one sync.
struct Host {
    /// Whether the next sync reports lost data.
    has_lost_data: Mutex<bool>,
}

impl Host {
    /// Syncs the file.
    fn sync(&self) -> io::Result<()> {
        let mut has_lost_data = self.has_lost_data.lock().unwrap();
        if std::mem::take(&mut *has_lost_data) {
            return Err(io::ErrorKind::Other.into());
        }
        Ok(())
    }
}

/// Executes a flush after a successful or failed sync of the guest.
type Flush = fn(&SyncedFile, io::Result<()>) -> io::Result<()>;

/// Blocks the thread until the flush is confirmed, like `Image::flush_with` for a pmem device.
fn block_until_confirmed(file: &SyncedFile, synced: io::Result<()>) -> io::Result<()> {
    synced.and_then(|()| file.confirm_flush())
}

/// Checks the flush after each wakeup, like the task of a disk.
fn check_after_wakeups(file: &SyncedFile, synced: io::Result<()>) -> io::Result<()> {
    synced?;
    let wakeup = Arc::new(Event::new().unwrap());
    while file.check_flush(Some(&wakeup))? == FlushState::Unconfirmed {
        wakeup.wait();
    }
    Ok(())
}

/// Runs a flush of the guest during a sync by the VMM. Returns whether the flush succeeded.
fn hides_loss_from_guest(flush: Flush) -> bool {
    let host = Arc::new(Host {
        has_lost_data: Mutex::new(true),
    });
    let file = Arc::new(SyncedFile::new(File::open("/dev/null").unwrap(), true));
    let guest = {
        let (host, file) = (Arc::clone(&host), Arc::clone(&file));
        thread::spawn(move || {
            let flushed = flush(&file, host.sync());
            flushed.inspect_err(|_| file.note_failed_flush()).is_ok()
        })
    };
    // The VMM relies only on a sync with the device at rest. An earlier one can succeed after a
    // flush that has received the error, and has not recorded it yet.
    let _ = file.sync_with(|_| host.sync());
    let is_hidden = guest.join().unwrap();
    file.sync_with(|_| host.sync()).unwrap_err();
    file.check_syncs().unwrap_err();
    is_hidden
}

#[test]
fn a_sync_by_the_vmm_does_not_hide_lost_data_from_the_guest() {
    let flushes: [Flush; 2] = [block_until_confirmed, check_after_wakeups];
    for flush in flushes {
        let all = Exploration::default();
        assert!(!all.can_happen(move || hides_loss_from_guest(flush)));
        let silent = all.with(Mistake::NoWakeups);
        assert!(silent.can_deadlock(move || _ = hides_loss_from_guest(flush)));
    }
}
