//! A lock that lets only one run use a lab host or a test VM at a time.
//!
//! Two runs overload a Mac or a small lab host, and tests then exceed their time limits. On a lab
//! host, they would also replace the programs of each other, and restore the settings of the host
//! in the wrong order. The runs can come from different worktrees, so the file is outside of them.

use std::env;
use std::fs::{File, TryLockError};
use std::io;
use std::path::Path;

/// The name of the lock file for the lab host and the VMs on it.
pub(super) const LAB_HOST: &str = "kiln-lab-host.lock";

/// Locks the file with this name in the temporary directory of the user, until all copies of the
/// result are closed. Prints a message if another process has locked the file.
pub(super) fn wait(name: &str) -> io::Result<File> {
    wait_for(&env::temp_dir().join(name), || {
        println!("waiting for the end of another run on the same test host");
    })
}

/// Locks a file until all copies of the result are closed. Calls `on_wait` if another process has
/// locked it.
fn wait_for(path: &Path, on_wait: impl FnOnce()) -> io::Result<File> {
    let file = File::create(path)?;
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            on_wait();
            file.lock()?;
        }
        Err(TryLockError::Error(error)) => return Err(error),
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn a_second_run_waits_for_the_end_of_the_first() {
        let path = env::temp_dir().join(format!("kiln-lock-test-{}", std::process::id()));
        let mut first = Some(wait_for(&path, || panic!("nothing holds the lock")).unwrap());
        let mut has_waited = false;
        let second = wait_for(&path, || {
            has_waited = true;
            first.take();
        });
        second.unwrap();
        assert!(has_waited);
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_copy_of_the_lock_holds_it_too() {
        let path = env::temp_dir().join(format!("kiln-lock-copy-{}", std::process::id()));
        let first = wait_for(&path, || panic!("nothing holds the lock")).unwrap();
        let mut copy = Some(first.try_clone().unwrap());
        drop(first);
        let second = wait_for(&path, || drop(copy.take()));
        second.unwrap();
        assert!(copy.is_none());
        fs::remove_file(&path).unwrap();
    }
}
