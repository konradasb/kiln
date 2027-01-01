//! Tests of the confined process.
//!
//! The processes are forks of a test program with several threads. The work in them starts no
//! threads, and uses only the memory allocator of the system, which supports forks.
//!
//! Each of these tests has its own process. Otherwise, a new process would keep the locks of the
//! tests of the store for a moment.

use std::hint::spin_loop;
use std::time::Instant;

use kiln_oci_image::ImageError;
use kiln_test_process::in_own_process;

use super::*;

/// Runs work in a confined process.
pub(super) fn run(work: impl FnOnce() -> Result<(), StoreError>) -> Result<(), StoreError> {
    run_task(Task::Conversion, work)
}

/// Runs work in a process that is confined for this task.
pub(super) fn run_task(
    task: Task,
    work: impl FnOnce() -> Result<(), StoreError>,
) -> Result<(), StoreError> {
    // SAFETY: the work in these tests starts no threads and waits for no locks.
    unsafe { run_in_fork(task, &[], CPU_TIME, work, &|| true) }
}

/// Runs work in a confined process with other settings.
fn run_with(
    kept: &[RawFd],
    cpu_time: Duration,
    work: impl FnOnce() -> Result<(), StoreError>,
    is_wanted: &dyn Fn() -> bool,
) -> Result<(), StoreError> {
    // SAFETY: the work in these tests starts no threads and waits for no locks.
    unsafe { run_in_fork(Task::Conversion, kept, cpu_time, work, is_wanted) }
}

/// Uses the CPU forever.
fn spin() -> Result<(), StoreError> {
    loop {
        spin_loop();
    }
}

#[test]
fn work_can_use_the_files_that_it_was_given() {
    in_own_process(|| {
        let (reader, writer) = io::pipe().unwrap();
        let work = || {
            (&writer).write_all(b"content").unwrap();
            Ok(())
        };
        run_with(&[writer.as_raw_fd()], CPU_TIME, work, &|| true).unwrap();
        drop(writer);
        assert_eq!(io::read_to_string(reader).unwrap(), "content");
    });
}

#[test]
fn a_failure_is_reported_with_its_reason() {
    in_own_process(|| {
        let error = run(|| Err(ImageError::NoImage.into())).unwrap_err();
        assert!(matches!(&error, StoreError::Refused(_)), "{error:?}");
        assert_eq!(error.to_string(), ImageError::NoImage.to_string());

        let full = || ImageError::TemporaryFile(io::ErrorKind::StorageFull.into());
        let error = run(|| Err(full().into())).unwrap_err();
        assert!(matches!(&error, StoreError::NotWritten(_)), "{error:?}");
        assert_eq!(error.to_string(), full().to_string());
    });
}

/// A compromised process could otherwise block the command, or control the terminal.
#[test]
fn output_is_part_of_the_message_which_has_a_limit() {
    in_own_process(|| {
        let work = || {
            io::stderr().write_all(&vec![b'e'; 1 << 20]).unwrap();
            Err(ImageError::NoImage.into())
        };
        let error = run(work).unwrap_err();
        assert_eq!(error.to_string(), "e".repeat(MAX_MESSAGE));
    });
}

#[test]
fn a_file_that_was_not_given_is_closed() {
    in_own_process(|| {
        let file = File::open("/dev/null").unwrap();
        let work = || {
            let error = (&file).read(&mut [0]).unwrap_err();
            // On macOS, the queue for the end of the parent can have the number of the closed file.
            // It cannot be read either.
            let expected = [Errno::BADF, Errno::NXIO].map(Errno::raw_os_error);
            assert!(expected.map(Some).contains(&error.raw_os_error()));
            Ok(())
        };
        run(work).unwrap();
    });
}

#[test]
fn the_cpu_time_has_a_limit() {
    in_own_process(|| {
        let error = run_with(&[], Duration::from_secs(1), spin, &|| true).unwrap_err();
        assert!(matches!(error, StoreError::TooLong), "{error:?}");
    });
}

/// A killed command would otherwise leave a process that uses the CPU.
#[test]
fn the_process_ends_with_its_parent() {
    in_own_process(|| {
        let (mut reader, writer) = io::pipe().unwrap();
        let kept = [writer.as_raw_fd()];
        let command = || {
            let work = || {
                (&writer).write_all(b"started").unwrap();
                spin()
            };
            let _ = run_with(&kept, CPU_TIME, work, &|| true);
            0
        };
        // SAFETY: the child uses only the pipe, starts no threads and waits for no locks.
        let command = unsafe { kiln_fork::fork(&kept, command) }.unwrap();
        drop(writer);
        let mut message = [0; 7];
        reader.read_exact(&mut message).unwrap();
        kill_process(command, Signal::KILL).unwrap();
        wait(command).unwrap();
        // This waits until no process has the other end of the pipe.
        assert_eq!(reader.read(&mut message).unwrap(), 0);
    });
}

#[test]
fn work_that_is_no_longer_wanted_is_cancelled() {
    in_own_process(|| {
        let started = Instant::now();
        let is_wanted = || started.elapsed() < Duration::from_millis(200);
        let error = run_with(&[], CPU_TIME, spin, &is_wanted).unwrap_err();
        assert!(matches!(error, StoreError::Cancelled), "{error:?}");
        assert!(started.elapsed() < Duration::from_secs(10));
    });
}

#[test]
fn a_process_with_several_threads_is_not_forked() {
    // The test program has a thread for each test.
    let error = std::thread::scope(|scope| {
        let thread = scope.spawn(|| run_confined(Task::Conversion, &[], || Ok(()), &|| true));
        thread.join().unwrap().unwrap_err()
    });
    assert!(matches!(error, StoreError::Process(_)), "{error:?}");
}
