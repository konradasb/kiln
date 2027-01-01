//! The locks on the files of a VM, which tell other runtime directories and hosts that it runs.

use std::fs::File;
use std::io::{self, ErrorKind};
use std::path::Path;

use rustix::io::{FdFlags, fcntl_setfd};

use super::VmFiles;

impl VmFiles {
    /// Locks the initramfs for the next process that this process starts.
    ///
    /// A VM in the foreground has no record in the store, and its overlay has no name. Without the
    /// lock, a command with another runtime directory could remove or replace the initramfs, which
    /// a snapshot needs. Returns `None` if the file system has no locks.
    pub(in crate::image_vm) fn lock_for_child_process(&self) -> Option<File> {
        let path = self.initramfs();
        let lock = || {
            let file = File::options().read(true).write(true).open(&path)?;
            file.try_lock()?;
            fcntl_setfd(&file, FdFlags::empty())?;
            io::Result::Ok(file)
        };
        lock()
            .inspect_err(|error| log::debug!("cannot lock {}: {error}", path.display()))
            .ok()
    }

    /// Returns whether a running VM uses the initramfs or one of the overlays. It can have another
    /// runtime directory, or be on another host.
    pub(crate) fn is_locked(&self) -> bool {
        is_locked(&self.initramfs())
            || self
                .overlays()
                .is_ok_and(|overlays| overlays.iter().any(|overlay| is_locked(overlay)))
    }
}

/// Returns whether a VM uses a file. A file whose lock cannot be checked counts as used.
fn is_locked(file: &Path) -> bool {
    // NFS refuses an exclusive lock through a file that is open only for reading.
    let file = match File::options().read(true).write(true).open(file) {
        Err(error) if error.kind() == ErrorKind::NotFound => return false,
        Err(_) => return true,
        Ok(file) => file,
    };
    // A child process that starts now would keep a lock that only ends with the open file.
    file.try_lock().is_err() || file.unlock().is_err()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;
    use std::{fs, thread};

    use kiln_error_codes::ErrorCode;
    use kiln_image_store::ImageStore;
    use kiln_test_files::TestDirectory;

    use super::*;

    #[test]
    fn a_lock_on_any_overlay_counts() {
        let store = TestDirectory::new("locked-vm-files");
        let files = VmFiles::of(ImageStore::new(store.to_path_buf()), "db");
        assert!(!files.is_locked());
        files.write(None).unwrap();
        fs::write(files.overlay(), "").unwrap();
        let second = files.directory().join("root.overlay.1");
        let locked = File::create(&second).unwrap();
        assert!(!files.is_locked());
        locked.lock().unwrap();
        assert!(files.is_locked());
        locked.unlock().unwrap();
        assert!(!files.is_locked());
        // The lock of a directory cannot be checked.
        fs::remove_file(&second).unwrap();
        fs::create_dir(&second).unwrap();
        assert!(files.is_locked());
    }

    #[test]
    fn a_locked_initramfs_is_not_replaced() {
        let store = TestDirectory::new("locked-initramfs");
        let files = VmFiles::of(ImageStore::new(store.to_path_buf()), "web");
        files.write(Some(b"one")).unwrap();
        let lock = files.lock_for_child_process().unwrap();
        assert!(files.is_locked());
        assert_eq!(
            files.write(Some(b"two")).unwrap_err().code,
            ErrorCode::NameTaken
        );
        assert_eq!(fs::read(files.initramfs()).unwrap(), b"one");
        // A helper process of the earlier VM can end shortly after it.
        let helper = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            lock.unlock().unwrap();
        });
        files.write(Some(b"two")).unwrap();
        helper.join().unwrap();
        assert_eq!(fs::read(files.initramfs()).unwrap(), b"two");
    }
}
