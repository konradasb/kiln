//! Tests of the permitted and the denied actions of a confined thread.
//!
//! A violation kills the process. Each action therefore runs in a separate process: this test
//! program, started again with the name of the action.
#![cfg(target_os = "linux")]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]
#![expect(unsafe_code, reason = "system calls without a safe interface")]

use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::net::{TcpListener, TcpStream};
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::time::Duration;
use std::{env, process, ptr, thread};

use io_uring::IoUring;
use kiln_confinement::{Confinement, Removal, ThreadKind};

/// The environment variable with the kind of thread and the action for a child process.
const ACTION: &str = "KILN_CONFINEMENT_TEST_ACTION";

/// The kinds of threads, by name.
const KINDS: [(&str, ThreadKind); 13] = [
    ("vcpu", ThreadKind::Vcpu),
    ("passthrough", ThreadKind::PassthroughVcpu),
    ("worker", ThreadKind::Worker),
    ("client", ThreadKind::DeviceClient),
    ("loader", ThreadKind::Loader),
    ("pager", ThreadKind::Pager),
    ("control", ThreadKind::Control),
    ("hotplug", ThreadKind::HotplugControl),
    ("forking", ThreadKind::ForkingControl),
    ("ring-server", ThreadKind::RingServer),
    ("exporter", ThreadKind::TraceExporter),
    ("converter", ThreadKind::ImageConverter),
    ("downloader", ThreadKind::ImageDownloader),
];

/// The file servers, by name. Unlike the other kinds, they open files.
const FILE_SERVERS: [(&str, ThreadKind); 2] = [
    ("file-server", ThreadKind::FileServer),
    ("forking-file-server", ThreadKind::ForkingFileServer),
];

/// Runs an action in a confined thread of another process. Returns the exit status of the process.
fn try_in_thread(kind: &str, action: &str) -> ExitStatus {
    let mut process = Command::new(env::current_exe().unwrap())
        .args(["--exact", "the_action_of_another_process"])
        .env(ACTION, format!("{kind} {action}"))
        .spawn()
        .unwrap();
    let status = process.wait().unwrap();
    fs::remove_file(own_file(process.id())).unwrap();
    status
}

/// Does nothing unless [`try_in_thread`] started this process.
#[test]
fn the_action_of_another_process() {
    let Ok(action) = env::var(ACTION) else {
        return;
    };
    let (kind, action) = action.split_once(' ').unwrap();
    let mut kinds = KINDS.into_iter().chain(FILE_SERVERS);
    let (_, kind) = kinds.find(|(name, _)| *name == kind).unwrap();
    let new: fn(ThreadKind) -> _ = match action {
        "use a permitted socket" => Confinement::with_host_sockets,
        "remove a permitted file" => |kind| {
            fs::write(permitted_file(), "").unwrap();
            // The path of another file is relative to the working directory.
            Confinement::new(kind)?
                .allow_removal(Removal::Files, Path::new("api.sock"))?
                .allow_removal(Removal::Files, &permitted_file())
        },
        _ => Confinement::new,
    };
    let action: fn() = match action {
        "allocate" => || drop(vec![1_u8; 1 << 24]),
        "panic" => || {
            let _ = std::panic::catch_unwind(|| panic!("as the test wants"));
        },
        "open a file" => || drop(File::open("/dev/null")),
        "find a file" => || open_with(libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC),
        "follow a link" => || open_with(libc::O_PATH | libc::O_CLOEXEC),
        "start a program" => || drop(Command::new("/bin/true").status()),
        "create a process" => create_process,
        "start a thread" => || drop(thread::Builder::new().spawn(|| {})),
        "make a ring" => || drop(IoUring::new(8)),
        "use the network" => || drop(TcpListener::bind("127.0.0.1:0")),
        "remove a file" => || {
            let error = fs::remove_file(own_file(process::id())).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::PermissionDenied);
        },
        "remove a permitted file" => || fs::remove_file(permitted_file()).unwrap(),
        "change a file" => || drop(File::options().write(true).open("/dev/null")),
        "open another file" => || {
            let error = File::open("/dev/null").unwrap_err();
            assert_eq!(error.kind(), ErrorKind::PermissionDenied);
        },
        "accept connections" => || {
            let error = TcpListener::bind("127.0.0.1:0").unwrap_err();
            assert_eq!(error.kind(), ErrorKind::PermissionDenied);
        },
        "connect to a server" => || {
            let error = TcpStream::connect("127.0.0.1:1").unwrap_err();
            assert_eq!(error.kind(), ErrorKind::ConnectionRefused);
        },
        "write at an offset" => || {
            let file = File::from(io::stderr().as_fd().try_clone_to_owned().unwrap());
            // A pipe or a terminal has no offsets, so the call may fail.
            let _ = file.write_at(b"", 0);
        },
        // Signal 0 only checks whether the process exists.
        "send a signal" => || {
            // SAFETY: the call has no pointers.
            unsafe { libc::syscall(libc::SYS_tkill, 1, 0) };
        },
        "change the scheduling" => || {
            // SAFETY: the kernel refuses the null pointer.
            unsafe { libc::syscall(libc::SYS_sched_setattr, 1, 0, 0) };
        },
        // The control thread does this for a deadline that a client sets.
        "set a timer" => || {
            // SAFETY: the call has no pointers.
            let file = unsafe { libc::timerfd_create(libc::CLOCK_BOOTTIME, libc::TFD_CLOEXEC) };
            // SAFETY: the kernel refuses the null pointers.
            unsafe { libc::timerfd_settime(file, 0, ptr::null(), ptr::null_mut()) };
            // SAFETY: the kernel refuses the null pointer to the ID, so no timer remains.
            unsafe {
                let no_timer = ptr::null_mut::<libc::timer_t>();
                libc::syscall(libc::SYS_timer_create, libc::CLOCK_MONOTONIC, 0, no_timer)
            };
        },
        // The control thread does this for a snapshot of a VM with a shared directory.
        "pass a socket" => || {
            let (near, _far) = UnixStream::pair().unwrap();
            // SAFETY: the kernel refuses the null pointer.
            unsafe { libc::sendmsg(near.as_raw_fd(), ptr::null(), 0) };
        },
        // A file server does this for each of its sockets.
        "limit a wait" => || {
            for timeout in [libc::SO_RCVTIMEO, libc::SO_SNDTIMEO] {
                // SAFETY: the kernel refuses the invalid descriptor.
                unsafe { libc::setsockopt(-1, libc::SOL_SOCKET, timeout, ptr::null(), 0) };
            }
        },
        "sleep" => || thread::sleep(Duration::from_millis(1)),
        "list a directory" => || {
            // SAFETY: the kernel refuses the invalid descriptor.
            unsafe { libc::syscall(libc::SYS_getdents64, -1, 0, 0) };
        },
        "leave a CPU" => || {
            // SAFETY: the kernel refuses the null pointer.
            unsafe { libc::syscall(libc::SYS_sched_setaffinity, 0, 0, 0) };
        },
        "move another thread" => || {
            // SAFETY: the kernel refuses the null pointer.
            unsafe { libc::syscall(libc::SYS_sched_setaffinity, 1, 0, 0) };
        },
        "use a socket of this host" | "use a permitted socket" => {
            || drop(UnixStream::connect("/nowhere"))
        }
        other => panic!("there is no action {other}"),
    };
    fs::write(own_file(process::id()), "").unwrap();
    let confinement = new(kind).unwrap();
    let thread = thread::spawn(move || {
        confinement.apply().unwrap();
        action();
    });
    thread.join().unwrap();
}

/// Creates a process that exits immediately.
fn create_process() {
    // SAFETY: the child calls only a function that is safe after a fork.
    match unsafe { libc::fork() } {
        // SAFETY: the call has no requirements.
        0 => unsafe { libc::_exit(0) },
        child => assert!(child > 0),
    }
}

/// Opens a file with these flags.
fn open_with(flags: libc::c_int) {
    // SAFETY: the path ends with a zero.
    let file = unsafe { libc::openat(libc::AT_FDCWD, c"/dev/null".as_ptr(), flags) };
    assert!(file >= 0);
}

/// Returns the path of the file that belongs to a child process.
fn own_file(process: u32) -> PathBuf {
    env::temp_dir().join(format!("kiln-violations-{process}"))
}

/// Returns the path of the file that this process may remove in one of the tests.
fn permitted_file() -> PathBuf {
    own_file(process::id()).with_extension("permitted")
}

#[test]
fn a_thread_can_do_its_work() {
    for (kind, _) in KINDS {
        for action in ["allocate", "panic"] {
            let status = try_in_thread(kind, action);
            assert!(status.success(), "{kind}: {action}: {status}");
        }
    }
}

/// The threads of a VM connect to Unix sockets only if a device or a memory server requires it.
#[test]
fn a_connection_to_the_host_needs_a_permission() {
    for kind in [
        "vcpu", "worker", "client", "pager", "control", "hotplug", "forking",
    ] {
        let status = try_in_thread(kind, "use a socket of this host");
        assert_eq!(status.signal(), Some(libc::SIGSYS), "{kind}: {status}");
    }
    for kind in ["worker", "client", "pager", "forking"] {
        let status = try_in_thread(kind, "use a permitted socket");
        assert!(status.success(), "{kind}: {status}");
    }
    // This process connects on behalf of a VM with hotplug.
    let status = try_in_thread("ring-server", "use a socket of this host");
    assert!(status.success(), "{status}");
}

/// The process that connects on behalf of a VM finds sockets by their names in a directory. Without
/// the flag, it could follow a link of the guest.
#[test]
fn the_ring_server_opens_files_only_for_their_paths() {
    let status = try_in_thread("ring-server", "find a file");
    assert!(status.success(), "{status}");
    let status = try_in_thread("ring-server", "follow a link");
    assert_eq!(status.signal(), Some(libc::SIGSYS), "{status}");
    for kind in ["vcpu", "worker", "control", "hotplug", "forking"] {
        let status = try_in_thread(kind, "find a file");
        assert_eq!(status.signal(), Some(libc::SIGSYS), "{kind}: {status}");
    }
}

/// The filter of the control thread allows the removal of files, and cannot see their paths.
#[test]
fn the_control_thread_can_remove_only_what_it_was_told() {
    for action in ["remove a file", "remove a permitted file"] {
        let status = try_in_thread("control", action);
        assert!(status.success(), "{action}: {status}");
    }
}

/// The filter of a download allows the files and sockets for the resolution of names. It cannot see
/// paths, and a UDP socket uses the same system calls as a TCP server.
#[test]
fn the_landlock_rules_limit_a_download() {
    for action in ["open another file", "accept connections"] {
        let status = try_in_thread("downloader", action);
        assert!(status.success(), "{action}: {status}");
    }
}

#[test]
fn a_download_uses_the_network_and_changes_no_files() {
    let status = try_in_thread("downloader", "connect to a server");
    assert!(status.success(), "{status}");
    for action in ["change a file", "use a socket of this host"] {
        let status = try_in_thread("downloader", action);
        assert_eq!(status.signal(), Some(libc::SIGSYS), "{action}: {status}");
    }
}

#[test]
fn anything_else_ends_the_process() {
    let violations = [
        "open a file",
        "start a program",
        "start a thread",
        "make a ring",
        "use the network",
        "send a signal",
        "change the scheduling",
        "move another thread",
    ];
    for (kind, _) in KINDS {
        for action in violations {
            // The filter of a download allows a part of these, and the Landlock rules prevent the
            // rest.
            if kind == "downloader" && ["open a file", "use the network"].contains(&action) {
                continue;
            }
            let status = try_in_thread(kind, action);
            // The control threads create the threads of a new device or a forked VM. A conversion
            // and a download use several threads.
            let has_threads = ["hotplug", "forking", "converter", "downloader"].contains(&kind);
            let is_allowed = has_threads && action == "start a thread"
                || kind == "ring-server" && action == "make a ring";
            if is_allowed {
                assert!(status.success(), "{action}: {status}");
                continue;
            }
            assert_eq!(
                status.signal(),
                Some(libc::SIGSYS),
                "{kind}: {action}: {status}"
            );
        }
    }
}

/// A VM that is not forkable could otherwise create processes through its file server.
#[test]
fn only_the_processes_of_a_forkable_vm_create_processes() {
    for (kind, _) in KINDS.into_iter().chain(FILE_SERVERS) {
        let status = try_in_thread(kind, "create a process");
        if ["forking", "forking-file-server"].contains(&kind) {
            assert!(status.success(), "{kind}: {status}");
        } else {
            assert_eq!(status.signal(), Some(libc::SIGSYS), "{kind}: {status}");
        }
    }
}

/// A VM process could otherwise remove the limits of its file servers, whose sockets it creates.
#[test]
fn a_file_server_limits_its_waits_and_a_vm_cannot_change_them() {
    for (kind, _) in KINDS.into_iter().chain(FILE_SERVERS) {
        let status = try_in_thread(kind, "limit a wait");
        let is_server = FILE_SERVERS.iter().any(|(server, _)| *server == kind);
        if is_server || kind == "downloader" {
            assert!(status.success(), "{kind}: {status}");
        } else {
            assert_eq!(status.signal(), Some(libc::SIGSYS), "{kind}: {status}");
        }
    }
}

/// The threads of a forked VM inherit the filter of the control thread, so this filter allows what
/// the loader needs.
#[test]
fn only_a_loader_changes_its_own_cpus() {
    for (kind, _) in KINDS {
        let status = try_in_thread(kind, "leave a CPU");
        if ["loader", "forking"].contains(&kind) {
            assert!(status.success(), "{status}");
        } else {
            assert_eq!(status.signal(), Some(libc::SIGSYS), "{kind}: {status}");
        }
    }
}

/// Most threads wait for events, and a `sleep` would delay them.
#[test]
fn only_threads_without_events_sleep() {
    for (kind, _) in KINDS {
        let status = try_in_thread(kind, "sleep");
        if ["loader", "forking", "exporter", "downloader"].contains(&kind) {
            assert!(status.success(), "{kind}: {status}");
        } else {
            assert_eq!(status.signal(), Some(libc::SIGSYS), "{kind}: {status}");
        }
    }
}

#[test]
fn only_a_file_server_lists_directories() {
    for (kind, _) in KINDS.into_iter().chain(FILE_SERVERS) {
        let status = try_in_thread(kind, "list a directory");
        if FILE_SERVERS.iter().any(|(server, _)| *server == kind) {
            assert!(status.success(), "{kind}: {status}");
        } else {
            assert_eq!(status.signal(), Some(libc::SIGSYS), "{kind}: {status}");
        }
    }
}

#[test]
fn only_a_control_thread_sets_a_timer() {
    for (kind, _) in KINDS {
        let status = try_in_thread(kind, "set a timer");
        if ["control", "hotplug", "forking"].contains(&kind) {
            assert!(status.success(), "{status}");
        } else {
            assert_eq!(status.signal(), Some(libc::SIGSYS), "{kind}: {status}");
        }
    }
}

/// The filter for a shared directory must not depend on hotplug or forks.
#[test]
fn only_a_control_thread_and_a_device_client_pass_a_socket() {
    for (kind, _) in KINDS {
        let status = try_in_thread(kind, "pass a socket");
        if ["client", "control", "hotplug", "forking"].contains(&kind) {
            assert!(status.success(), "{kind}: {status}");
        } else {
            assert_eq!(status.signal(), Some(libc::SIGSYS), "{kind}: {status}");
        }
    }
}

/// The registers of a PCI device of the host are in a file at an offset. So is the size of a disk
/// with an overlay, which every control thread can change.
#[test]
fn only_threads_that_change_files_or_registers_write_at_an_offset() {
    let writers = [
        "passthrough",
        "loader",
        "control",
        "hotplug",
        "forking",
        "converter",
        "downloader",
    ];
    for (kind, _) in KINDS {
        let status = try_in_thread(kind, "write at an offset");
        if writers.contains(&kind) {
            assert!(status.success(), "{kind}: {status}");
        } else {
            assert_eq!(status.signal(), Some(libc::SIGSYS), "{kind}: {status}");
        }
    }
}
