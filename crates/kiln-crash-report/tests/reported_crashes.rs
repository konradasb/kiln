//! Tests that a crash is told, and always ends the process: Firecracker's issues #6416 to #6419
//! and #6462 are about handlers that wait for their own thread, or cannot run at all.
//!
//! Each crash happens in a process of its own: this test program, started again with the name of
//! what to do. `crates/kiln/tests/crashes.rs` does some of this to Kiln itself.
#![cfg(any(target_os = "linux", target_os = "macos"))]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]
#![expect(unsafe_code, reason = "crashes are not safe")]

use std::alloc::System;
use std::fs::File;
use std::hint::black_box;
use std::io::{self, Read, Write, pipe};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::process::ExitStatusExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use std::{env, ptr, thread};

use kiln_confinement::{Confinement, ThreadKind};
use kiln_crash_report::{ReportingAllocator, report_crashes};
use kiln_test_files::{TestDirectory, unlinked_file};
use rustix::fs::{CWD, Mode, OFlags, fcntl_setfl, mkfifoat};
use rustix::process::{Pid, Signal, kill_process};

/// As in the `kiln` binary, but with the allocator of the C library.
#[global_allocator]
static ALLOCATOR: ReportingAllocator<System> = ReportingAllocator(System);

/// More bytes than any process can have, but not more than a `Vec` accepts.
const TOO_MUCH: usize = 1 << 62;

/// The signal of an access to the guard page below a stack, and its name.
const FULL_STACK: (i32, &str) = if cfg!(target_os = "macos") {
    (libc::SIGBUS, "its stack is full (SIGBUS)")
} else {
    (libc::SIGSEGV, "its stack is full (SIGSEGV)")
};

/// Has the name of what the process is to do, if it is one of ours.
const ACTION: &str = "KILN_CRASH_TEST_ACTION";

/// How long a process may take to end. One that waits for itself never does.
const DEADLINE: Duration = Duration::from_secs(10);

/// A file without content. The thread that wants it may not make one.
static EMPTY_FILE: OnceLock<OwnedFd> = OnceLock::new();

/// What the process prints once it does something that a signal can interrupt.
const BUSY: &str = "busy";

/// Does nothing unless [`start`] started this process. What it does is done in a thread that may
/// do as little as one that serves devices.
#[test]
fn the_action_of_another_process() {
    let Ok(action) = env::var(ACTION) else {
        return;
    };
    report_crashes().unwrap();
    let action: fn() = match &*action {
        "read nothing" => read_nothing,
        "fill the stack" => || assert_ne!(depth(black_box(1)), 0),
        "read after the end of a file" => read_after_end_of_file,
        "run what is no instruction" => run_no_instruction,
        "read nothing in a library" => read_nothing_in_library,
        "panic" => || panic!("as the test wants"),
        "panic at length" => || panic!("{}", "long ".repeat(200)),
        "crash with locks" => || {
            let _locked = (io::stdout().lock(), io::stderr().lock());
            read_nothing();
        },
        "panic with locks" => || {
            let _locked = (io::stdout().lock(), io::stderr().lock());
            panic!("as the test wants");
        },
        "allocate too much" => allocate_too_much,
        "allocate too much with locks" => || {
            let _locked = (io::stdout().lock(), io::stderr().lock());
            allocate_too_much();
        },
        "grow too much" => || {
            let mut bytes = black_box(vec![1_u8]);
            bytes.reserve_exact(TOO_MUCH);
            black_box(bytes);
        },
        "be busy" => be_busy,
        other => panic!("there is no action {other}"),
    };
    EMPTY_FILE.set(unlinked_file(&[]).into()).unwrap();
    let confinement = Confinement::new(ThreadKind::Worker).unwrap();
    let thread = thread::Builder::new().name("worker".to_owned());
    let thread = thread.spawn(move || {
        confinement.apply().unwrap();
        action();
    });
    thread.unwrap().join().unwrap();
}

fn read_nothing() {
    // SAFETY: it is not, which is the point.
    unsafe { black_box(ptr::without_provenance::<u8>(0x10).read_volatile()) };
}

/// Crashes in the C library, which is a separate file on macOS and a part of the program on Linux.
fn read_nothing_in_library() {
    // SAFETY: it is not, which is the point.
    unsafe { black_box(libc::strlen(black_box(ptr::without_provenance(0x10)))) };
}

/// Never returns, and has a frame for each call.
fn depth(count: usize) -> usize {
    let frame = black_box([count; 64]);
    if count == usize::MAX {
        return 0;
    }
    depth(count.wrapping_add(1)).wrapping_add(frame[count % 64])
}

/// Maps a file that has nothing in it.
fn read_after_end_of_file() {
    let file = EMPTY_FILE.get().unwrap().as_raw_fd();
    let (protection, flags) = (libc::PROT_READ, libc::MAP_SHARED);
    // SAFETY: the mapping is a new one, and has no page that can be read.
    unsafe {
        let page = libc::mmap(ptr::null_mut(), 4096, protection, flags, file, 0);
        black_box(page.cast::<u8>().read_volatile());
    }
}

fn run_no_instruction() {
    // SAFETY: it ends the process.
    unsafe {
        #[cfg(target_arch = "x86_64")]
        std::arch::asm!("ud2");
        #[cfg(target_arch = "aarch64")]
        std::arch::asm!("udf #0");
    }
}

/// Requests zeroed memory, which is a separate method of an allocator.
fn allocate_too_much() {
    black_box(vec![0_u8; black_box(TOO_MUCH)]);
}

/// Has the locks of the C library, of the standard files and one of its own for most of the time.
fn be_busy() {
    static LOCK: Mutex<Vec<String>> = Mutex::new(Vec::new());
    println!("{BUSY}");
    loop {
        let mut texts = LOCK.lock().unwrap();
        texts.push(format!("{:?}", Instant::now()));
        print!("{}", texts.concat());
        eprint!(".");
        if texts.len() > 100 {
            texts.clear();
        }
    }
}

fn start(action: &str, error: Stdio) -> Child {
    let mut process = Command::new(env::current_exe().unwrap());
    process.args(["--exact", "the_action_of_another_process", "--nocapture"]);
    process.env(ACTION, action).stdout(Stdio::piped());
    process.stderr(error).spawn().unwrap()
}

/// Waits for the end of a process.
#[track_caller]
fn end_of(process: &mut Child) -> ExitStatus {
    let started = Instant::now();
    loop {
        if let Some(status) = process.try_wait().unwrap() {
            return status;
        }
        if started.elapsed() > DEADLINE {
            process.kill().unwrap();
        }
        assert!(started.elapsed() <= DEADLINE, "the process did not end");
        thread::sleep(Duration::from_millis(1));
    }
}

/// Returns how a process ended that did something, and what it said of that.
fn crash(action: &str) -> (ExitStatus, String) {
    let mut process = start(action, Stdio::piped());
    let status = end_of(&mut process);
    let mut error = String::new();
    let mut stream = process.stderr.take().unwrap();
    stream.read_to_string(&mut error).unwrap();
    println!("{action}: {status}\n{error}");
    (status, error)
}

#[test]
fn a_crash_is_told_and_ends_the_process_as_it_always_does() {
    for (action, signal, reason) in [
        (
            "read nothing",
            libc::SIGSEGV,
            "SIGSEGV for the address 0x10",
        ),
        ("fill the stack", FULL_STACK.0, FULL_STACK.1),
        (
            "read after the end of a file",
            libc::SIGBUS,
            "SIGBUS for the address 0x",
        ),
        (
            "run what is no instruction",
            libc::SIGILL,
            "SIGILL for the address 0x",
        ),
        (
            "crash with locks",
            libc::SIGSEGV,
            "SIGSEGV for the address 0x10",
        ),
    ] {
        let (status, error) = crash(action);
        assert_eq!(status.signal(), Some(signal), "{action}: {status}");
        assert!(error.starts_with(&format!("error: Kiln crashed: {reason}")));
        assert!(error.contains(", in the thread `worker` at kiln+0x"));
        assert!(error.ends_with("\n  more: kiln explain KILN-E0306\n"));
        // Once, and nothing else.
        assert_eq!(error.lines().count(), 3);
    }
}

#[test]
fn a_crash_in_a_library_names_the_library() {
    let (status, error) = crash("read nothing in a library");
    assert_eq!(status.signal(), Some(libc::SIGSEGV), "{status}");
    let place = if cfg!(target_os = "macos") {
        " at libsystem_platform.dylib+0x"
    } else {
        " at kiln+0x"
    };
    assert!(error.contains(place), "{error}");
}

#[test]
fn a_panic_ends_the_process_wherever_it_is() {
    for action in ["panic", "panic with locks"] {
        let (status, error) = crash(action);
        assert_eq!(status.code(), Some(134), "{action}: {status}");
        let start = "error: Kiln crashed: as the test wants, in the thread `worker` at ";
        assert!(error.starts_with(start));
        assert!(error.contains("tests/reported_crashes.rs:"));
        assert_eq!(error.lines().count(), 3);
    }
}

#[test]
fn a_failed_allocation_ends_the_process_with_a_report() {
    for (action, size) in [
        ("allocate too much", TOO_MUCH),
        ("allocate too much with locks", TOO_MUCH),
        ("grow too much", TOO_MUCH + 1),
    ] {
        let (status, error) = crash(action);
        assert_eq!(status.code(), Some(134), "{action}: {status}");
        let expected = format!(
            "error: Kiln ended: an allocation of {size} bytes failed, in the thread `worker`\n"
        );
        assert!(error.starts_with(&expected), "{error}");
        assert!(error.contains("\n  fix: free memory on the host"));
        assert_eq!(error.lines().count(), 3);
    }
}

#[test]
fn a_full_pipe_does_not_block_the_report() {
    let (reader, mut writer) = pipe().unwrap();
    fcntl_setfl(&writer, OFlags::NONBLOCK).unwrap();
    while writer.write(&[b'.'; 4096]).is_ok() {}
    fcntl_setfl(&writer, OFlags::empty()).unwrap();
    for (action, code, signal) in [
        ("read nothing", None, Some(libc::SIGSEGV)),
        ("panic", Some(134), None),
        ("allocate too much", Some(134), None),
    ] {
        let status = end_of(&mut start(action, writer.try_clone().unwrap().into()));
        assert_eq!((status.code(), status.signal()), (code, signal), "{status}");
    }
    drop(reader);
}

/// macOS reports a pipe as writable if it has room for a part of a report.
#[test]
fn a_nearly_full_pipe_does_not_block_the_report() {
    let directory = TestDirectory::new("crash-report");
    let path = directory.join("fifo");
    mkfifoat(CWD, &path, Mode::RUSR | Mode::WUSR).unwrap();
    // This open for both directions waits for no other process.
    let fifo = File::options().read(true).write(true).open(&path).unwrap();
    let (reader, writer) = pipe().unwrap();
    for (mut reader, mut writer) in [
        (fifo.try_clone().unwrap(), fifo),
        (OwnedFd::from(reader).into(), OwnedFd::from(writer).into()),
    ] {
        for free in [1, 511, 512, 700] {
            fcntl_setfl(&writer, OFlags::NONBLOCK).unwrap();
            for size in [4096, 1] {
                while writer.write(&vec![b'.'; size]).is_ok() {}
            }
            fcntl_setfl(&writer, OFlags::empty()).unwrap();
            reader.read_exact(&mut vec![0; free]).unwrap();
            let output = writer.try_clone().unwrap().into();
            let status = end_of(&mut start("panic at length", output));
            assert_eq!(status.code(), Some(134), "{free} free bytes: {status}");
        }
    }
}

/// Not every terminal supports a write that never blocks.
#[cfg(target_os = "linux")]
#[test]
fn a_terminal_receives_the_report() {
    use rustix::fs::open;
    use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};

    let controller = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
    grantpt(&controller).unwrap();
    unlockpt(&controller).unwrap();
    let path = ptsname(&controller, Vec::new()).unwrap();
    let flags = OFlags::RDWR | OFlags::NOCTTY;
    let terminal = open(path.as_c_str(), flags, Mode::empty()).unwrap();
    let status = end_of(&mut start("panic", terminal.into()));
    assert_eq!(status.code(), Some(134), "{status}");
    // The report is smaller than the buffer of a terminal, so one read returns all of it.
    let mut report = [0; 4096];
    let size = File::from(controller).read(&mut report).unwrap();
    let report = String::from_utf8_lossy(&report[..size]);
    assert!(report.starts_with("error: Kiln crashed: as the test wants"));
}

/// Whatever the thread was doing, and whichever lock it had.
#[test]
fn a_signal_at_any_moment_ends_the_process() {
    for round in 0..60 {
        let mut process = start("be busy", Stdio::piped());
        let (mut output, mut error) = (
            process.stdout.take().unwrap(),
            process.stderr.take().unwrap(),
        );
        let output = thread::spawn(move || {
            let mut start = Vec::new();
            while !start.ends_with(BUSY.as_bytes()) {
                let mut byte = [0];
                output.read_exact(&mut byte).unwrap();
                start.extend(byte);
            }
            // So that it never waits for long.
            thread::spawn(move || io::copy(&mut output, &mut io::sink()));
        });
        let error = thread::spawn(move || {
            let mut text = String::new();
            error.read_to_string(&mut text).unwrap();
            text
        });
        output.join().unwrap();
        thread::sleep(Duration::from_micros(round * 37));
        kill_process(Pid::from_child(&process), Signal::SEGV).unwrap();
        let status = end_of(&mut process);
        let error = error.join().unwrap();
        // macOS does not report that a process sent the signal.
        let said = if cfg!(target_os = "macos") {
            assert_eq!(status.signal(), Some(libc::SIGSEGV), "{status}: {error}");
            "error: Kiln crashed: SIGSEGV for the address 0x"
        } else {
            assert_eq!(status.code(), Some(139), "{status}: {error}");
            "error: Kiln was ended by SIGSEGV, which the process "
        };
        assert_eq!(error.matches(said).count(), 1, "{error}");
    }
}
