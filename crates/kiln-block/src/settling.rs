//! Makes an overlay durable after its freeze for a fork.
//!
//! The storage can take a long time for this, and no guest should be paused meanwhile. A separate
//! process therefore does it, while the VM and its children continue. Only their flushes wait,
//! because an overlay cannot be durable before the layer below. They learn the outcome from a pipe
//! that nobody reads from: it contains a byte once the layer is durable, and it has no writer if
//! the process ended before.

use std::fs::File;
use std::io::{self, ErrorKind, PipeReader, PipeWriter, Write, pipe};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::sync::Arc;
use std::time::{Duration, Instant};

use kiln_overlay::Overlay;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;

use crate::overlay_file::record_failed_sync;
use crate::system;

/// The interval between two checks whether the wait is still wanted.
const INTERVAL: Timespec = Timespec {
    tv_sec: 0,
    tv_nsec: 50_000_000,
};

/// The interval between two attempts to write to a full file system.
const RETRY_INTERVAL: Duration = Duration::from_secs(1);

/// The time limit for the layers below with [`WhenFull::Fail`]. Their settler can wait for space.
const LIMIT_BELOW: Duration = Duration::from_secs(10);

/// What a [`Settler`] does if the file system is full.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WhenFull {
    /// Wait for space, until no VM waits for the settler any more. Flushes of the guests also wait.
    Wait,
    /// Fail, also if a layer below is not durable after some seconds. All flushes above the layer
    /// then fail until the VMs are started again.
    Fail,
}

/// The state of the layer below an overlay.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Settlement {
    /// The layer may not be durable yet.
    Pending,
    /// The layer is durable.
    Durable,
    /// The layer will never be durable, because the host could not write it.
    Failed,
}

/// Reports the state of the layer below an overlay. Several processes can share it.
#[derive(Clone, Debug)]
pub(crate) struct Settling(Arc<PipeReader>);

impl Settling {
    /// Returns the current state.
    pub(crate) fn settlement(&self) -> Settlement {
        self.look(Timespec::default())
    }

    /// Returns a new descriptor that becomes readable when the state changes.
    pub(crate) fn duplicate(&self) -> io::Result<OwnedFd> {
        self.0.as_fd().try_clone_to_owned()
    }

    /// Waits until the layer is durable, while `is_wanted` returns true. Returns whether the layer
    /// is durable.
    ///
    /// # Errors
    ///
    /// Fails if the layer will never be durable.
    pub(crate) fn wait(&self, mut is_wanted: impl FnMut() -> bool) -> io::Result<bool> {
        while is_wanted() {
            match self.look(INTERVAL) {
                Settlement::Pending => {}
                Settlement::Durable => return Ok(true),
                Settlement::Failed => return Err(failed_below()),
            }
        }
        Ok(false)
    }

    /// Returns the state when it is no longer pending, or after `timeout`.
    fn look(&self, timeout: Timespec) -> Settlement {
        let mut files = [PollFd::new(&*self.0, PollFlags::IN)];
        match poll(&mut files, Some(&timeout)) {
            Ok(_) | Err(Errno::INTR) => {}
            Err(_) => return Settlement::Failed,
        }
        let [file] = files;
        if file.revents().is_empty() {
            Settlement::Pending
        } else if system::has_data(&self.0, file.revents()) {
            Settlement::Durable
        } else {
            Settlement::Failed
        }
    }
}

/// Returns the error for an overlay whose layer below will never be durable.
fn failed_below() -> io::Error {
    io::Error::other("the host could not write the layer below the overlay")
}

/// Returns the error for an overlay whose layer below was not durable in time.
fn late_below() -> io::Error {
    io::Error::other("the layer below the overlay was not durable in time")
}

impl From<PipeReader> for Settling {
    fn from(reader: PipeReader) -> Self {
        Self(Arc::new(reader))
    }
}

impl AsFd for Settling {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

/// Reports that a layer is durable. A drop without this report means that the layer will never be.
#[derive(Debug)]
pub(crate) struct SettlingSender(PipeWriter);

impl SettlingSender {
    /// Returns whether a VM still waits for the report.
    fn is_wanted(&self) -> bool {
        // macOS reports the end of the last reader only together with a requested event.
        let mut files = [PollFd::new(&self.0, PollFlags::OUT)];
        let _ = poll(&mut files, Some(&Timespec::default()));
        let closed = PollFlags::ERR | PollFlags::HUP;
        files.iter().all(|file| !file.revents().intersects(closed))
    }
}

/// Returns whether an operation failed because the file system or the quota of the user is full.
fn is_full(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded
    )
}

/// Returns both ends of the pipe for a layer.
pub(crate) fn settling() -> io::Result<(SettlingSender, Settling)> {
    let (reader, writer) = pipe()?;
    Ok((SettlingSender(writer), Settling::from(reader)))
}

/// The remaining work after the freeze of an overlay. Flushes of the VM and its children wait until
/// this work is complete, and fail if the settler is dropped.
#[derive(Debug)]
#[must_use = "flushes of the guests wait for the settler"]
pub struct Settler {
    /// The frozen overlay.
    pub(crate) overlay: Overlay,
    /// The file of the overlay.
    pub(crate) file: Arc<File>,
    /// A second descriptor of the overlay, if a sync through `file` may be in flight. Linux reports
    /// a write error once for each descriptor, so this sync can consume an error before the settler
    /// sees it.
    pub(crate) checked: Option<Arc<File>>,
    /// The state of the layer below, if it may not be durable either.
    pub(crate) below: Option<Settling>,
    /// Reports the end to the waiting VMs.
    pub(crate) sender: SettlingSender,
}

impl Settler {
    /// Returns the files that [`Self::run`] needs.
    pub fn files(&self) -> impl Iterator<Item = BorrowedFd<'_>> {
        let below = self.below.iter().map(AsFd::as_fd);
        let checked = self.checked.iter().map(|file| file.as_fd());
        [self.file.as_fd(), self.sender.0.as_fd()]
            .into_iter()
            .chain(checked)
            .chain(below)
    }

    /// Makes the layer durable, and waits for the completion.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot write this layer or one below.
    pub fn run(self, when_full: WhenFull) -> io::Result<()> {
        let mut result = Ok(());
        settle_all(vec![self], when_full, |error| result = Err(error));
        result
    }

    /// Returns whether the layer below no longer delays this one.
    ///
    /// Without a VM that waits, no flush can complete any more, so the order of the layers is
    /// irrelevant. This settler then releases the one below, which may be waiting for space.
    fn is_ready(&mut self) -> io::Result<bool> {
        match self.below.as_ref().map(Settling::settlement) {
            Some(Settlement::Pending) if self.sender.is_wanted() => return Ok(false),
            Some(Settlement::Failed) => return Err(failed_below()),
            _ => self.below = None,
        }
        Ok(true)
    }

    /// Makes the layer durable, and reports this to the waiting VMs.
    fn finish(&mut self) -> io::Result<()> {
        // First the data, so that the map never refers to lost data. Then the map and the header.
        self.check()?;
        self.overlay.finish_freeze(&self.file)?;
        self.check()?;
        // The waiting VMs may have ended.
        let _ = self.sender.0.write_all(&[1]);
        Ok(())
    }

    /// Syncs the overlay through the second descriptor, if there is one. After a failure, no later
    /// attempt succeeds: this descriptor does not report the error again, and the other one may
    /// have reported it to the abandoned sync.
    fn check(&mut self) -> io::Result<()> {
        let synced = self.checked.as_ref().map(kiln_file_sync::sync_all);
        synced
            .unwrap_or(Ok(()))
            .inspect_err(|_| record_failed_sync(&mut self.overlay))
    }
}

/// Makes several layers durable, and waits for the completion. Passes each error to `report`.
///
/// The layers can be on different file systems, so none waits for an unrelated one that is full.
pub fn settle_all(settlers: Vec<Settler>, when_full: WhenFull, report: impl FnMut(io::Error)) {
    let limit_below = match when_full {
        WhenFull::Wait => Duration::MAX,
        WhenFull::Fail => LIMIT_BELOW,
    };
    settle_within(limit_below, settlers, when_full, report);
}

/// Implements [`settle_all`] with a time limit for the layers below.
pub(crate) fn settle_within(
    limit_below: Duration,
    settlers: Vec<Settler>,
    when_full: WhenFull,
    mut report: impl FnMut(io::Error),
) {
    let started = Instant::now();
    let with_attempts = settlers
        .into_iter()
        .map(|settler| (settler, Attempts::default()));
    let mut waiting: Vec<_> = with_attempts.collect();
    loop {
        waiting.retain_mut(|(settler, attempts)| {
            let result = settler.is_ready().and_then(|is_ready| {
                if !is_ready {
                    let is_late = started.elapsed() >= limit_below;
                    return if is_late {
                        Err(late_below())
                    } else {
                        Ok(false)
                    };
                }
                let is_wanted = settler.sender.is_wanted();
                attempts.make(when_full, is_wanted, || settler.finish())
            });
            match result {
                Ok(is_done) => !is_done,
                Err(error) => {
                    report(error);
                    false
                }
            }
        });
        if waiting.is_empty() {
            return;
        }
        let below = waiting.iter().filter_map(|(settler, _)| {
            let below = settler.below.as_ref()?;
            Some(PollFd::new(below, PollFlags::IN))
        });
        // A confined thread may not use the system calls of `thread::sleep`.
        let _ = poll(&mut below.collect::<Vec<_>>(), Some(&INTERVAL));
    }
}

/// The attempts to write to a file system that may be full.
#[derive(Debug, Default)]
struct Attempts {
    /// The last error and its time, if the file system was full.
    last: Option<(io::Error, Instant)>,
}

impl Attempts {
    /// Calls `operation`, unless the last attempt was shortly before. Returns whether it has
    /// succeeded, or false if it has to be repeated. Without a VM that waits, a full file system is
    /// an error.
    fn make(
        &mut self,
        when_full: WhenFull,
        is_wanted: bool,
        operation: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<bool> {
        let is_first = match self.last.take() {
            None => true,
            Some((error, _)) if !is_wanted => return Err(error),
            Some((error, time)) if time.elapsed() < RETRY_INTERVAL => {
                self.last = Some((error, time));
                return Ok(false);
            }
            Some(_) => false,
        };
        match operation() {
            // After a failed sync of the data, the next attempt fails with another error.
            Err(error) if is_full(&error) && when_full == WhenFull::Wait => {
                if is_first {
                    log::warn!("the file system is full, so flushes of forked VMs wait for space");
                }
                self.last = Some((error, Instant::now()));
                Ok(false)
            }
            result => result.map(|()| true),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use kiln_overlay::{Layers, WhenNew};
    use kiln_test_files::unlinked_file;

    use super::*;

    #[test]
    fn every_reader_receives_the_outcome() {
        let (mut sender, settling) = settling().unwrap();
        assert_eq!(settling.settlement(), Settlement::Pending);
        assert!(!settling.wait(|| false).unwrap());
        sender.0.write_all(&[1]).unwrap();
        for settling in [&settling, &settling.clone(), &settling] {
            assert_eq!(settling.settlement(), Settlement::Durable);
        }
        drop(sender);
        assert!(settling.wait(|| true).unwrap());

        let (sender, settling) = super::settling().unwrap();
        drop(sender);
        assert_eq!(settling.settlement(), Settlement::Failed);
        settling.wait(|| true).unwrap_err();
    }

    #[test]
    fn an_attempt_is_repeated_while_the_file_system_is_full() {
        let full = |kind: ErrorKind| move || Err(kind.into());
        let unexpected = || unreachable!("an attempt too early");
        let mut attempts = Attempts::default();
        let mut wait = |is_wanted, operation: &dyn Fn() -> io::Result<()>| {
            attempts.make(WhenFull::Wait, is_wanted, operation)
        };
        assert!(!wait(true, &full(ErrorKind::QuotaExceeded)).unwrap());
        assert!(!wait(true, &unexpected).unwrap());
        thread::sleep(RETRY_INTERVAL);
        assert!(!wait(true, &full(ErrorKind::StorageFull)).unwrap());
        thread::sleep(RETRY_INTERVAL);
        assert!(wait(true, &|| Ok(())).unwrap());

        // The end of the last VM ends the wait at once.
        assert!(!wait(false, &full(ErrorKind::StorageFull)).unwrap());
        let error = wait(false, &unexpected).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::StorageFull);

        let error = wait(true, &full(ErrorKind::Other)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Other);
        let error = attempts.make(WhenFull::Fail, true, full(ErrorKind::StorageFull));
        assert_eq!(error.unwrap_err().kind(), ErrorKind::StorageFull);
    }

    /// An error of a full file system leads to another attempt, which the host lets succeed.
    #[test]
    fn a_layer_with_a_lost_write_is_not_durable_in_a_later_attempt() {
        let file = Arc::new(unlinked_file(b""));
        let (sender, settling) = settling().unwrap();
        let mut settler = Settler {
            overlay: Overlay::open(&file, 8, Layers::none(8), WhenNew::Create).unwrap(),
            checked: Some(Arc::clone(&file)),
            file,
            below: None,
            sender,
        };
        let synced = settler.checked.take();
        // The host cannot sync a pipe.
        let (reader, _writer) = pipe().unwrap();
        settler.checked = Some(Arc::new(File::from(OwnedFd::from(reader))));
        settler.finish().unwrap_err();
        settler.checked = synced;
        settler.finish().unwrap_err();
        assert_eq!(settling.settlement(), Settlement::Pending);
    }

    #[test]
    fn a_settler_learns_that_no_vm_waits() {
        let (sender, settling) = settling().unwrap();
        let other = settling.clone();
        drop(settling);
        assert!(sender.is_wanted());
        drop(other);
        assert!(!sender.is_wanted());
    }
}
