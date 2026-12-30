//! Tests of the confined process.
//!
//! The processes are forks of a test program with several threads. The work in them starts no
//! threads, and uses only the memory allocator of musl, which supports forks.

use std::hint::spin_loop;
use std::net::TcpListener;
use std::process::Command;
use std::time::Instant;

use kiln_oci_image::ImageError;

use super::*;

/// Runs work in a confined process.
fn run(work: impl FnOnce() -> Result<(), StoreError>) -> Result<(), StoreError> {
    run_with(&[], CPU_TIME, work, &|| true)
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

/// The C library needs these files to connect to a registry by name.
#[test]
fn a_download_reads_no_files_but_those_for_names_of_hosts() {
    let work = || {
        for path in RESOLVER_FILES {
            // `io::read_to_string` would also request the size, which the process may not do.
            let read = |mut file: File| file.read(&mut [0; 4096]);
            let error = File::open(path).and_then(read).err();
            let is_unexpected = error.filter(|error| error.kind() != io::ErrorKind::NotFound);
            assert!(is_unexpected.is_none(), "{path}: {is_unexpected:?}");
        }
        let error = File::open("/etc/passwd").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        Ok(())
    };
    // SAFETY: the work starts no threads and waits for no locks.
    unsafe { run_in_fork(Task::Download, &[], CPU_TIME, work, &|| true) }.unwrap();
}

/// Uses the CPU forever.
fn spin() -> Result<(), StoreError> {
    loop {
        spin_loop();
    }
}

#[test]
fn work_can_use_the_files_that_it_was_given() {
    let (reader, writer) = io::pipe().unwrap();
    let work = || {
        (&writer).write_all(b"content").unwrap();
        Ok(())
    };
    run_with(&[writer.as_raw_fd()], CPU_TIME, work, &|| true).unwrap();
    drop(writer);
    assert_eq!(io::read_to_string(reader).unwrap(), "content");
}

#[test]
fn a_failure_is_reported_with_its_reason() {
    let error = run(|| Err(ImageError::NoImage.into())).unwrap_err();
    assert!(matches!(&error, StoreError::Refused(_)), "{error:?}");
    assert_eq!(error.to_string(), ImageError::NoImage.to_string());

    let full = || ImageError::TemporaryFile(io::ErrorKind::StorageFull.into());
    let error = run(|| Err(full().into())).unwrap_err();
    assert!(matches!(&error, StoreError::NotWritten(_)), "{error:?}");
    assert_eq!(error.to_string(), full().to_string());
}

/// An image could exploit a bug in the decompression.
#[test]
fn a_forbidden_action_ends_the_process() {
    let actions: [fn(); 3] = [
        || drop(File::open("/dev/null")),
        || drop(TcpListener::bind("127.0.0.1:0")),
        || drop(Command::new("/bin/true").status()),
    ];
    for action in actions {
        let work = || {
            action();
            Ok(())
        };
        let error = run(work).unwrap_err();
        let is_violation = matches!(&error, StoreError::Crashed { end, .. } if end == "SIGSYS");
        assert!(is_violation, "{error:?}");
    }
}

/// A compromised process could otherwise block the command, or control the terminal.
#[test]
fn output_is_part_of_the_message_which_has_a_limit() {
    let work = || {
        io::stderr().write_all(&vec![b'e'; 1 << 20]).unwrap();
        Err(ImageError::NoImage.into())
    };
    let error = run(work).unwrap_err();
    assert_eq!(error.to_string(), "e".repeat(MAX_MESSAGE));
}

#[test]
fn a_file_that_was_not_given_is_closed() {
    let file = File::open("/dev/null").unwrap();
    let work = || {
        let error = (&file).read(&mut [0]).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(Errno::BADF.raw_os_error()));
        Ok(())
    };
    run(work).unwrap();
}

#[test]
fn the_cpu_time_has_a_limit() {
    let error = run_with(&[], Duration::from_secs(1), spin, &|| true).unwrap_err();
    assert!(matches!(error, StoreError::TooLong), "{error:?}");
}

#[test]
fn the_memory_has_a_limit() {
    let work = || {
        let size = MEMORY.as_usize();
        let mut memory: Vec<u8> = Vec::new();
        assert!(memory.try_reserve_exact(size).is_err());
        memory.try_reserve_exact(size / 2).unwrap();
        Ok(())
    };
    run(work).unwrap();
}

#[test]
fn work_that_is_no_longer_wanted_is_cancelled() {
    let started = Instant::now();
    let is_wanted = || started.elapsed() < Duration::from_millis(200);
    let error = run_with(&[], CPU_TIME, spin, &is_wanted).unwrap_err();
    assert!(matches!(error, StoreError::Cancelled), "{error:?}");
    assert!(started.elapsed() < Duration::from_secs(10));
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
