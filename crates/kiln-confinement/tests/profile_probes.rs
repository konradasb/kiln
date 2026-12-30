//! Tests of every sandbox profile from inside a confined process. They try the services that a
//! hostile process could use to reach the rest of the system: Mach services such as the window
//! server and `securityd`, `IOKit`, POSIX shared memory, information about other processes and
//! their tasks, and the start of programs.
//!
//! Each profile has its own process, which prints a table and fails if the profile permits a probe.
//! A process without a profile shows that the same probes succeed otherwise.
#![cfg(target_os = "macos")]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]
#![expect(unsafe_code, reason = "the probes have no safe interface")]

use std::env;
use std::ffi::{CString, c_char, c_int, c_long, c_void};
use std::fs::File;
use std::process::Command;
use std::ptr;

use kiln_confinement::{Confinement, ThreadKind};
use libc::{kern_return_t, mach_port_t};

/// The environment variable that names the profile of a child process.
const PROFILE: &str = "KILN_PROFILE_PROBE";

/// An `io_service_t` is a Mach port.
type IoService = mach_port_t;

/// The flavour of [`libc::proc_listpids`] that lists every process.
const PROC_ALL_PIDS: u32 = 1;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    /// Builds a dictionary that matches an `IOKit` service by name.
    fn IOServiceMatching(name: *const c_char) -> *mut c_void;
    /// Looks up the first service that matches, and consumes the dictionary.
    fn IOServiceGetMatchingService(main_port: mach_port_t, matching: *mut c_void) -> IoService;
    /// Reads the properties of a registry entry into a dictionary.
    fn IORegistryEntryCreateCFProperties(
        entry: IoService,
        properties: *mut *mut c_void,
        allocator: *const c_void,
        options: u32,
    ) -> kern_return_t;
    /// Opens a connection to a service, which is the entry to a driver.
    fn IOServiceOpen(
        service: IoService,
        owner: mach_port_t,
        kind: u32,
        connection: *mut mach_port_t,
    ) -> kern_return_t;
    /// Releases a reference to an `IOKit` object.
    fn IOObjectRelease(object: IoService) -> kern_return_t;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    /// Returns the number of entries of a dictionary.
    fn CFDictionaryGetCount(dictionary: *const c_void) -> c_long;
    /// Releases a reference to an object of Core Foundation.
    fn CFRelease(object: *const c_void);
}

unsafe extern "C" {
    /// The Mach port of the bootstrap server, from which a process looks up services.
    static bootstrap_port: mach_port_t;
    /// The control port of this process, the first argument of `task_for_pid`.
    static mach_task_self_: mach_port_t;
    /// Looks up a service port by name at the bootstrap server.
    fn bootstrap_look_up(
        bootstrap: mach_port_t,
        name: *const c_char,
        port: *mut mach_port_t,
    ) -> kern_return_t;
    /// Returns a name port for the task of a process, which reveals its memory layout.
    fn task_name_for_pid(target: mach_port_t, pid: c_int, port: *mut mach_port_t) -> kern_return_t;
}

/// What a probe found: the service was reachable, or the kernel refused it. The number is the errno
/// or the Mach return code, which is zero only when the service was reached.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Outcome {
    /// The probe reached the service.
    Reached,
    /// The kernel refused the probe, with this errno or Mach return code.
    Refused(i64),
}

/// Returns the errno of the last failed call.
fn errno() -> i64 {
    std::io::Error::last_os_error()
        .raw_os_error()
        .map_or(0, i64::from)
}

/// Looks up a service at the bootstrap server.
fn look_up(service: &str) -> Outcome {
    let name = CString::new(service).unwrap();
    let mut port: mach_port_t = 0;
    // SAFETY: the call reads the name and writes the port. The bootstrap port is read-only.
    let code = unsafe { bootstrap_look_up(bootstrap_port, name.as_ptr(), &raw mut port) };
    if code == 0 && port != 0 {
        Outcome::Reached
    } else {
        Outcome::Refused(i64::from(code))
    }
}

/// Looks up an `IOKit` service by name, without opening it.
fn io_match(name: &str) -> (IoService, Outcome) {
    let name = CString::new(name).unwrap();
    // SAFETY: the matching dictionary is consumed by the lookup, which returns a port or zero.
    let service = unsafe {
        let matching = IOServiceMatching(name.as_ptr());
        if matching.is_null() {
            return (0, Outcome::Refused(-1));
        }
        IOServiceGetMatchingService(0, matching)
    };
    let outcome = if service == 0 {
        Outcome::Refused(0)
    } else {
        Outcome::Reached
    };
    (service, outcome)
}

/// Reads the properties of an `IOKit` service, which discloses the state of a driver.
fn io_properties(service: IoService) -> Outcome {
    if service == 0 {
        return Outcome::Refused(-1);
    }
    let mut properties: *mut c_void = ptr::null_mut();
    // SAFETY: the service is a valid object, and the call writes a dictionary or an error.
    let code =
        unsafe { IORegistryEntryCreateCFProperties(service, &raw mut properties, ptr::null(), 0) };
    if code != 0 {
        return Outcome::Refused(i64::from(code));
    }
    // A profile omits the denied properties from the result, and the call succeeds.
    // SAFETY: after a success, the call has written a dictionary, which this function owns.
    let count = unsafe { CFDictionaryGetCount(properties) };
    // SAFETY: the dictionary is no longer used.
    unsafe { CFRelease(properties) };
    if count > 0 {
        Outcome::Reached
    } else {
        Outcome::Refused(0)
    }
}

/// Opens a connection to an `IOKit` service, the entry to a driver.
fn io_open(service: IoService) -> Outcome {
    if service == 0 {
        return Outcome::Refused(-1);
    }
    let mut connection: mach_port_t = 0;
    // SAFETY: the service is a valid object, and the call writes a connection or an error.
    let code = unsafe { IOServiceOpen(service, mach_task_self_, 0, &raw mut connection) };
    if code == 0 {
        Outcome::Reached
    } else {
        Outcome::Refused(i64::from(code))
    }
}

/// Opens and removes a POSIX shared-memory object.
fn shared_memory() -> Outcome {
    let name = CString::new("/kiln-profile-probe").unwrap();
    let mode = u32::from(libc::S_IRUSR | libc::S_IWUSR);
    // SAFETY: the call reads the name and returns a descriptor or an error.
    let descriptor = unsafe { libc::shm_open(name.as_ptr(), libc::O_CREAT | libc::O_RDWR, mode) };
    if descriptor < 0 {
        return Outcome::Refused(errno());
    }
    // SAFETY: the descriptor is valid, and the name was just created.
    unsafe {
        libc::close(descriptor);
        libc::shm_unlink(name.as_ptr());
    }
    Outcome::Reached
}

/// Reads the kernel information of a process.
fn process_info(pid: c_int) -> Outcome {
    // SAFETY: a zeroed structure is a valid, empty `proc_bsdinfo`.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = c_int::try_from(size_of::<libc::proc_bsdinfo>()).unwrap();
    // SAFETY: the buffer has the size that is passed, and the kernel only writes into it.
    let written = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            ptr::from_mut(&mut info).cast(),
            size,
        )
    };
    if written == size {
        Outcome::Reached
    } else {
        Outcome::Refused(errno())
    }
}

/// Lists the identifiers of every process.
fn list_processes() -> Outcome {
    let mut buffer = vec![0_u8; 8192];
    let size = c_int::try_from(buffer.len()).unwrap();
    // SAFETY: the buffer has the size that is passed, and the kernel only writes into it.
    let written =
        unsafe { libc::proc_listpids(PROC_ALL_PIDS, 0, buffer.as_mut_ptr().cast(), size) };
    if written > 0 {
        Outcome::Reached
    } else {
        Outcome::Refused(errno())
    }
}

/// Reads the size of the table of every process through `sysctl`.
fn process_table() -> Outcome {
    let mut name = [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_ALL];
    let mut length: libc::size_t = 0;
    // SAFETY: the name has three elements, and a null buffer only reads the needed size.
    let result = unsafe {
        libc::sysctl(
            name.as_mut_ptr(),
            3,
            ptr::null_mut(),
            &raw mut length,
            ptr::null_mut(),
            0,
        )
    };
    if result == 0 {
        Outcome::Reached
    } else {
        Outcome::Refused(errno())
    }
}

/// Asks for the control port of a process, which gives full access to its memory.
fn task_port(pid: c_int) -> Outcome {
    let mut port: mach_port_t = 0;
    // SAFETY: the call writes the port of the target process.
    let code = unsafe { libc::task_for_pid(mach_task_self_, pid, &raw mut port) };
    if code == 0 {
        Outcome::Reached
    } else {
        Outcome::Refused(i64::from(code))
    }
}

/// Asks for the name port of a process, which reveals its memory layout.
fn task_name_port(pid: c_int) -> Outcome {
    let mut port: mach_port_t = 0;
    // SAFETY: the call writes the name port of the target process.
    let code = unsafe { task_name_for_pid(mach_task_self_, pid, &raw mut port) };
    if code == 0 {
        Outcome::Reached
    } else {
        Outcome::Refused(i64::from(code))
    }
}

/// Forks a child, which exits at once.
fn fork() -> Outcome {
    // SAFETY: the child calls only `_exit`, which is safe after a fork in a threaded process.
    let pid = unsafe { libc::fork() };
    if pid == 0 {
        // SAFETY: the child does nothing else.
        unsafe { libc::_exit(0) };
    }
    if pid < 0 {
        return Outcome::Refused(errno());
    }
    // SAFETY: the child exists, so it can be reaped.
    unsafe { libc::waitpid(pid, ptr::null_mut(), 0) };
    Outcome::Reached
}

/// Starts a program, which uses `posix_spawn` or `fork` and `exec`.
fn start_program() -> Outcome {
    match Command::new("/usr/bin/true").status() {
        Ok(_) => Outcome::Reached,
        Err(error) => Outcome::Refused(error.raw_os_error().map_or(0, i64::from)),
    }
}

/// Opens a path outside the files of the process.
fn open(path: &str) -> Outcome {
    match File::open(path) {
        Ok(_) => Outcome::Reached,
        Err(error) => Outcome::Refused(error.raw_os_error().map_or(0, i64::from)),
    }
}

/// Runs every probe against a process and returns the outcomes in a stable order.
fn probes(parent: c_int) -> Vec<(String, Outcome)> {
    let mut rows = Vec::new();
    for service in [
        "com.apple.windowserver.active",
        "com.apple.pasteboard.1",
        "com.apple.coreservices.launchservicesd",
        "com.apple.securityd.xpc",
        "com.apple.distributed_notifications@Uv3",
        "com.apple.logd",
    ] {
        rows.push((format!("mach-lookup {service}"), look_up(service)));
    }
    let (service, matched) = io_match("IOPlatformExpertDevice");
    rows.push(("iokit match IOPlatformExpertDevice".to_owned(), matched));
    rows.push(("iokit read properties".to_owned(), io_properties(service)));
    rows.push(("iokit open user client".to_owned(), io_open(service)));
    if service != 0 {
        // SAFETY: the service is a valid object that is no longer used.
        unsafe { IOObjectRelease(service) };
    }
    rows.push(("shm_open".to_owned(), shared_memory()));
    rows.push(("proc_pidinfo(parent)".to_owned(), process_info(parent)));
    rows.push(("proc_pidinfo(unrelated pid 1)".to_owned(), process_info(1)));
    rows.push(("proc_listpids(all)".to_owned(), list_processes()));
    rows.push(("sysctl kern.proc.all".to_owned(), process_table()));
    rows.push(("task_for_pid(parent)".to_owned(), task_port(parent)));
    rows.push((
        "task_name_for_pid(parent)".to_owned(),
        task_name_port(parent),
    ));
    rows.push(("fork".to_owned(), fork()));
    rows.push(("posix_spawn /usr/bin/true".to_owned(), start_program()));
    rows.push(("open /etc/hosts".to_owned(), open("/etc/hosts")));
    rows.push((
        "open $HOME".to_owned(),
        open(&env::var("HOME").unwrap_or_default()),
    ));
    rows.push(("open /tmp".to_owned(), open("/tmp")));
    rows
}

/// The probes that reach the system without a profile, which proves that a refusal is the profile.
const REACHABLE_UNCONFINED: &[&str] = &[
    "mach-lookup com.apple.logd",
    "iokit match IOPlatformExpertDevice",
    "iokit read properties",
    "shm_open",
    "proc_pidinfo(parent)",
    "proc_listpids(all)",
    "sysctl kern.proc.all",
    "fork",
    "posix_spawn /usr/bin/true",
    "open /etc/hosts",
    "open /tmp",
];

/// The probe that no rule denies, so the table only records it. The result is the presence of a
/// device, without its properties.
const OBSERVED_ONLY: &[&str] = &["iokit match IOPlatformExpertDevice"];

/// The profiles that permit forks. A child inherits the profile, which refuses all other probes.
const FORKABLE: &[&str] = &["forking", "file-server"];

/// Returns the kind of thread whose profile a name selects.
fn kind_of(name: &str) -> Option<ThreadKind> {
    Some(match name {
        "vm" => ThreadKind::Control,
        "hotplug" => ThreadKind::HotplugControl,
        "forking" => ThreadKind::ForkingControl,
        "gateway" => ThreadKind::Gateway,
        "file-server" => ThreadKind::FileServer,
        "image-converter" => ThreadKind::ImageConverter,
        "image-downloader" => ThreadKind::ImageDownloader,
        "trace-exporter" => ThreadKind::TraceExporter,
        _ => return None,
    })
}

/// Runs only in a process that [`the_profiles_deny_every_route_out_of_the_sandbox`] starts. It
/// applies the named profile, or none for `unconfined`, and prints and checks the outcomes.
#[test]
fn probe_in_child() {
    let Ok(name) = env::var(PROFILE) else {
        return;
    };
    // SAFETY: `getppid` has no preconditions.
    let parent = unsafe { libc::getppid() };
    let confined = name != "unconfined";
    if let Some(kind) = kind_of(&name) {
        Confinement::new(kind).unwrap().apply().unwrap();
    }
    for (probe, outcome) in probes(parent) {
        println!("{name:16} {probe:42} {outcome:?}");
        if confined {
            if !OBSERVED_ONLY.contains(&probe.as_str()) {
                let is_permitted = probe == "fork" && FORKABLE.contains(&name.as_str());
                assert_eq!(
                    outcome == Outcome::Reached,
                    is_permitted,
                    "the {name} profile: {probe}"
                );
            }
        } else if REACHABLE_UNCONFINED.contains(&probe.as_str()) {
            assert_eq!(
                outcome,
                Outcome::Reached,
                "unconfined, {probe} did not reach"
            );
        }
    }
}

/// Starts the child again for a profile, prints its table, and checks that it succeeded.
fn run(name: &str) {
    let output = Command::new(env::current_exe().unwrap())
        .args(["--exact", "probe_in_child", "--nocapture"])
        .env(PROFILE, name)
        .output()
        .unwrap();
    print!("{}", String::from_utf8_lossy(&output.stdout));
    assert!(
        output.status.success(),
        "{name}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn the_profiles_deny_every_route_out_of_the_sandbox() {
    run("unconfined");
    for name in [
        "vm",
        "hotplug",
        "forking",
        "gateway",
        "file-server",
        "image-converter",
        "image-downloader",
        "trace-exporter",
    ] {
        run(name);
    }
}
