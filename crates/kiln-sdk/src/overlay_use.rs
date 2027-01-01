//! New overlays that several requests use at the same time.
//!
//! [`Client::add_disk`](crate::Client::add_disk) creates a missing overlay, and removes it if the
//! VM refuses the disk. Another thread can add a disk with the same overlay meanwhile. It finds the
//! file, and its VM can accept the disk, whose data would be lost with the file. The last request
//! therefore removes the overlay, and only if no VM has used it.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

/// The overlays of the current requests, by their absolute paths.
static OVERLAYS: Mutex<BTreeMap<PathBuf, State>> = Mutex::new(BTreeMap::new());

/// The state of an overlay.
#[derive(Debug, Default)]
struct State {
    /// The number of requests.
    request_count: usize,
    /// Whether one of them has created the file.
    is_new: bool,
    /// Whether a VM uses the file, or may use it.
    is_used: bool,
}

/// The use of an overlay by one request, which begins before the file is opened.
#[derive(Debug)]
pub(crate) struct OverlayUse {
    /// The path.
    path: PathBuf,
}

impl OverlayUse {
    /// Begins the use of an overlay.
    pub(crate) fn begin(path: PathBuf) -> Self {
        change(&path, |state| {
            state.request_count = state.request_count.saturating_add(1);
        });
        Self { path }
    }

    /// Records that this request has created the file.
    pub(crate) fn mark_as_new(&self) {
        change(&self.path, |state| state.is_new = true);
    }

    /// Records that a VM uses the file, or may use it.
    pub(crate) fn mark_as_used(&self) {
        change(&self.path, |state| state.is_used = true);
    }
}

impl Drop for OverlayUse {
    /// Removes the file if this was the last request, and no VM uses the new file.
    fn drop(&mut self) {
        // A request of another thread waits until the file is removed, and then creates another.
        let mut overlays = OVERLAYS.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(state) = overlays.get_mut(&self.path) else {
            return;
        };
        state.request_count = state.request_count.saturating_sub(1);
        if state.request_count > 0 {
            return;
        }
        if state.is_new
            && !state.is_used
            && let Err(error) = remove_empty_overlay(&self.path)
        {
            log::warn!("cannot remove {}: {error}", self.path.display());
        }
        overlays.remove(&self.path);
    }
}

/// Changes the state of an overlay.
fn change(path: &Path, change: impl FnOnce(&mut State)) {
    let mut overlays = OVERLAYS.lock().unwrap_or_else(PoisonError::into_inner);
    change(overlays.entry(path.to_owned()).or_default());
}

/// Removes an overlay that the caller has created, and that no VM has used. A VM writes to the file
/// as soon as it accepts the disk, so a file with content belongs to a VM of another program.
///
/// # Errors
///
/// Fails if the file cannot be examined or removed. An absent file is no error.
pub fn remove_empty_overlay(path: &Path) -> io::Result<()> {
    let result = fs::metadata(path).and_then(|file| {
        if file.len() == 0 {
            fs::remove_file(path)
        } else {
            Ok(())
        }
    });
    match result {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use kiln_test_files::TestDirectory;

    use super::*;

    #[test]
    fn the_last_request_removes_an_unused_overlay() {
        let directory = TestDirectory::new("sdk-overlay-use");
        let path = directory.join("overlay");
        for (is_used, content, remains) in [
            (false, "", false),
            (true, "", true),
            // A VM of another program has accepted the disk.
            (false, "data", true),
        ] {
            let first = OverlayUse::begin(path.clone());
            fs::write(&path, "").unwrap();
            first.mark_as_new();
            let second = OverlayUse::begin(path.clone());
            drop(first);
            assert!(path.exists());
            if is_used {
                second.mark_as_used();
            }
            fs::write(&path, content).unwrap();
            drop(second);
            assert_eq!(path.exists(), remains);
        }
        // The file is not new any more.
        fs::write(&path, "").unwrap();
        drop(OverlayUse::begin(path.clone()));
        assert!(path.exists());
        assert!(OVERLAYS.lock().unwrap().get(&path).is_none());
    }
}
