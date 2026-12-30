//! Tests of the locks that keep commands from changing the same VM at the same time.

use std::thread;

use super::*;

/// A time limit that a test can wait for.
const SHORT: Duration = Duration::from_millis(20);

/// A time limit that no test reaches.
const LONG: Duration = Duration::from_secs(60);

#[test]
fn only_one_command_changes_a_vm() {
    let scratch = Scratch::new();
    scratch.add("web");
    let directory = scratch.0.vm("web");
    let first = directory.lock_changes(&|| true).unwrap().unwrap();
    let second = directory.lock_changes_within(SHORT, &|| true);
    assert_eq!(code(second), Some(ErrorCode::StateNotAllowed));
    // A signal ends the wait at once.
    let cancelled = directory.lock_changes_within(LONG, &|| false).unwrap_err();
    assert_eq!(cancelled.detail, "the request was cancelled");
    // The lock of the process and those of other VMs are independent.
    scratch.add("db");
    assert!(directory.lock_after_end().unwrap().is_some());
    let other = scratch.0.vm("db").lock_changes(&|| true);
    assert!(other.unwrap().is_some());

    drop(first);
    // A free lock is acquired even after a signal, so that a removal is complete. A process that
    // another test has just started keeps a copy of the first lock until its program runs.
    let deadline = Instant::now() + LONG;
    let lock = loop {
        match directory.lock_changes(&|| false) {
            Err(failure) if Instant::now() < deadline => {
                assert_eq!(failure.detail, "the request was cancelled");
                thread::sleep(Duration::from_millis(1));
            }
            outcome => break outcome.unwrap(),
        }
    };
    assert!(lock.is_some());
}

#[test]
fn a_waiting_command_does_not_change_a_later_vm_with_the_same_name() {
    let scratch = Scratch::new();
    scratch.add("web");
    let directory = scratch.0.vm("web");
    let first = directory.lock_changes(&|| true).unwrap().unwrap();
    let same = scratch.0.vm("web");
    thread::scope(|scope| {
        let (sender, receiver) = std::sync::mpsc::channel();
        let waiting = scope.spawn(move || {
            // The first call shows that the thread has opened the directory.
            let is_wanted = || sender.send(()).is_ok();
            same.lock_changes_within(LONG, &is_wanted)
        });
        receiver.recv().unwrap();
        let lock = directory.lock_after_end().unwrap().unwrap();
        directory.remove(lock).unwrap();
        directory.clone().claim().unwrap().keep();
        drop(first);
        // The receiver exists until the thread has finished.
        assert!(waiting.join().unwrap().unwrap().is_none());
        drop(receiver);
    });
    let absent = Scratch::new();
    let lock = absent.0.vm("web").lock_changes(&|| true);
    assert!(lock.unwrap().is_none());
}

#[test]
fn a_name_is_reserved_for_the_removal_of_data() {
    let scratch = Scratch::new();
    let directory = scratch.0.vm("web");
    let creation = directory.clone().claim().unwrap();
    assert!(directory.reserve().unwrap().is_none());
    drop(creation);
    let reserved = directory.reserve().unwrap().unwrap();
    assert_eq!(code(directory.clone().claim()), Some(ErrorCode::NameTaken));
    drop(reserved);
    assert_eq!(fs::read_dir(&scratch.0.path).unwrap().count(), 0);
    scratch.add("web");
    assert!(directory.reserve().unwrap().is_none());
    assert_eq!(scratch.names(), ["web"]);
}

#[test]
fn a_name_stays_reserved_while_the_files_of_its_vm_are_removed() {
    let scratch = Scratch::new();
    scratch.add("web");
    let directory = scratch.0.vm("web");
    let lock = directory.lock_after_end().unwrap().unwrap();
    directory.unlist(&lock).unwrap();
    assert_eq!(scratch.names(), [""; 0]);
    assert_eq!(code(directory.clone().claim()), Some(ErrorCode::NameTaken));
    directory.remove(lock).unwrap();
    drop(directory.claim().unwrap());
}

#[test]
#[cfg(target_os = "linux")]
fn the_process_with_the_lock_is_recognised() {
    use std::process::{Command, Stdio};

    use rustix::process::{Pid, getpid};

    let scratch = Scratch::new();
    let claim = scratch.0.vm("web").claim().unwrap();
    let start = |input| {
        Command::new("sleep")
            .arg("60")
            .stdin(input)
            .spawn()
            .unwrap()
    };
    let mut holder = start(claim.lock().unwrap().to_stdio().unwrap());
    let mut other = start(Stdio::null());
    let is_locked_by = |id| claim.directory().is_locked_by(id);
    let [is_holder, is_other] = [&holder, &other].map(|child| is_locked_by(Pid::from_child(child)));
    for child in [&mut holder, &mut other] {
        child.kill().unwrap();
        child.wait().unwrap();
    }
    assert!(is_holder && !is_other);
    assert!(!is_locked_by(getpid()));
}
