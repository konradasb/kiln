//! Makes an overlay durable after its freeze for a fork.
//!
//! The storage can take a long time for this, and no guest should be paused meanwhile. A separate
//! process therefore does it, while the VM and its children continue. Only their flushes wait,
//! because an overlay cannot be durable before the layer below. They learn the outcome from a pipe
//! that nobody reads from: it contains a byte once the layer is durable, and it has no writer if
//! the process ended before.

use std::fs::File;
use std::io::{self, PipeReader, PipeWriter, Write, pipe};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::sync::Arc;

use kiln_overlay::Overlay;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;

use crate::system;

/// The interval between two checks whether the wait is still wanted.
const INTERVAL: Timespec = Timespec {
    tv_sec: 0,
    tv_nsec: 50_000_000,
};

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
                Settlement::Failed => {
                    let problem = "the host could not write the layer below the overlay";
                    return Err(io::Error::other(problem));
                }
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
    pub fn run(mut self) -> io::Result<()> {
        if let Some(below) = &self.below {
            below.wait(|| true)?;
        }
        // First the data, so that the map never refers to lost data. Then the map and the header.
        self.check()?;
        self.overlay.finish_freeze(&self.file)?;
        self.check()?;
        // The waiting VMs may have ended.
        let _ = self.sender.0.write_all(&[1]);
        Ok(())
    }

    /// Syncs the overlay through the second descriptor, if there is one.
    fn check(&self) -> io::Result<()> {
        self.checked.as_ref().map_or(Ok(()), |file| file.sync_all())
    }
}

#[cfg(test)]
mod tests {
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
}
