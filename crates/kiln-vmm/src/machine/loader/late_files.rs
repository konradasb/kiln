//! The files that are closed at the end of a machine, while the VM is closed.
//!
//! The kernel waits for RCU grace periods before it returns from the close of a tap device, of the
//! owner of firewall rules, or of a VM. Each of them can take tens of milliseconds. The loader
//! thread has no other work at the end, so it closes the files of the networks while the control
//! thread closes the VM.

use std::sync::{Arc, Mutex, PoisonError};

/// Files of any type. They are closed when they are dropped.
type Files = Vec<Box<dyn Send>>;

/// The files. After the drop of this value, all of them are closed.
#[derive(Default)]
pub(in crate::machine) struct LateFiles(SharedFiles);

/// The access of the loader thread to the files.
#[derive(Clone, Default)]
pub(super) struct SharedFiles(Arc<Mutex<Files>>);

impl LateFiles {
    /// Adds a file.
    pub(in crate::machine) fn add(&self, file: impl Send + 'static) {
        self.0.with(|files| files.push(Box::new(file)));
    }

    /// Returns the access for the loader thread.
    pub(super) fn share(&self) -> SharedFiles {
        self.0.clone()
    }
}

impl Drop for LateFiles {
    /// Closes the files that the loader thread has not begun to close, for example because it still
    /// writes a snapshot. Otherwise, waits for that thread.
    fn drop(&mut self) {
        self.0.close();
    }
}

impl SharedFiles {
    /// Closes all files. Another caller waits until they are closed.
    pub(super) fn close(&self) {
        self.with(Files::clear);
    }

    /// Calls a function with the files.
    fn with(&self, change: impl FnOnce(&mut Files)) {
        change(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Sender, channel};
    use std::thread;
    use std::time::Duration;

    use super::*;

    /// A file whose close takes some time, and which then reports the name of the thread.
    struct SlowFile(Sender<Option<String>>);

    impl Drop for SlowFile {
        fn drop(&mut self) {
            thread::sleep(Duration::from_millis(50));
            let name = thread::current().name().map(str::to_owned);
            self.0.send(name).unwrap();
        }
    }

    #[test]
    fn the_drop_waits_for_the_other_thread() {
        let (sender, closed) = channel();
        let files = LateFiles::default();
        files.add(SlowFile(sender));
        let shared = files.share();
        let (begin, has_begun) = channel();
        let close = move || {
            shared.with(|files| {
                begin.send(()).unwrap();
                files.clear();
            });
        };
        let thread = kiln_thread::thread("closer").spawn(close).unwrap();
        has_begun.recv().unwrap();
        drop(files);
        assert_eq!(closed.try_recv().unwrap().as_deref(), Some("closer"));
        thread.join().unwrap();
    }

    #[test]
    fn the_drop_closes_the_remaining_files() {
        let (sender, closed) = channel();
        let files = LateFiles::default();
        files.add(SlowFile(sender));
        let shared = files.share();
        drop(files);
        closed.try_recv().unwrap();
        shared.close();
        closed.try_recv().unwrap_err();
    }
}
