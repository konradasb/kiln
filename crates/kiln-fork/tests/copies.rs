//! Tests of what a forked child inherits.
#![cfg(target_os = "linux")]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]
#![expect(unsafe_code, reason = "`fork` is unsafe")]

use std::hint::black_box;
use std::io::{PipeReader, PipeWriter, Read, Write, pipe, stderr};
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use rustix::process::{Pid, WaitOptions, WaitStatus, waitpid};

/// Waits for a child, and returns its exit code.
fn exit_code(copy: Pid) -> Option<i32> {
    let (_, status) = waitpid(Some(copy), WaitOptions::empty()).unwrap().unwrap();
    WaitStatus::exit_status(status)
}

/// Returns the output of a child, once all copies of the writer are closed.
fn all_from(mut reader: PipeReader, writer: PipeWriter) -> String {
    drop(writer);
    let mut said = String::new();
    reader.read_to_string(&mut said).unwrap();
    said
}

#[test]
fn a_copy_has_its_own_memory_and_only_the_files_that_it_is_given() {
    let (reader, writer) = pipe().unwrap();
    let others: Vec<_> = (0..20).map(|_| pipe().unwrap()).collect();
    let middle = others.get(10).unwrap().0.try_clone().unwrap();
    let mut value = vec![1; 1 << 20];
    let kept = [writer.as_raw_fd(), middle.as_raw_fd()];
    let is_open = |file: i32| {
        // SAFETY: the call only reads a flag.
        let flags = unsafe { libc::fcntl(file, libc::F_GETFD) };
        flags != -1
    };
    let child = || {
        value.fill(2);
        let sum: usize = value.iter().sum();
        let open: Vec<_> = (3..1024).filter(|file| is_open(*file)).collect();
        let mut expected = [writer.as_raw_fd(), middle.as_raw_fd()];
        expected.sort_unstable();
        let has_others = open != expected;
        (&writer)
            .write_all(format!("{sum} {has_others}").as_bytes())
            .unwrap();
        7
    };
    // SAFETY: the child uses only the kept files, and memory that no other thread uses.
    let copy = unsafe { kiln_fork::fork(&kept, child) }.unwrap();
    assert_eq!(exit_code(copy), Some(7));
    assert_eq!(all_from(reader, writer), format!("{} false", 2 << 20));
    assert_eq!(value.iter().sum::<usize>(), 1 << 20);
}

#[test]
fn a_panic_ends_the_copy_and_not_the_original() {
    // SAFETY: the child uses no resources.
    let copy = unsafe { kiln_fork::fork(&[], || panic!("as the test wants")) }.unwrap();
    assert_eq!(exit_code(copy), Some(101));
}

/// The other threads hold the lock of standard error nearly all the time.
#[test]
fn a_copy_can_write_to_the_log_whatever_other_threads_do() {
    let has_ended = AtomicBool::new(false);
    thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| {
                while !has_ended.load(Ordering::Relaxed) {
                    let _log = stderr().lock();
                    drop(black_box(vec![0; 64]));
                }
            });
        }
        for _ in 0..200 {
            let child = || {
                let _log = stderr().lock();
                u8::try_from(black_box(vec![0; 9]).len()).unwrap()
            };
            // SAFETY: the child uses only its own memory and the standard files.
            let copy = unsafe { kiln_fork::fork(&[], child) }.unwrap();
            assert_eq!(exit_code(copy), Some(9));
        }
        has_ended.store(true, Ordering::Relaxed);
    });
}
