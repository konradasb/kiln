//! System call rules of each kind of thread.
//!
//! The rules come from traces of the threads while Linux guests used every device. They
//! deliberately omit every call that opens a file, starts a program or thread, makes memory
//! executable, or creates an `io_uring`, whose requests bypass the filter. VMs that are forkable or
//! support hotplug are an exception for threads (decisions 0059 and 0135). Another process creates
//! their rings (decision 0214).

mod allowed;
mod program;
mod requests;

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use libc::{c_int, c_long};
use seccompiler::BpfProgram;

use super::{HostSockets, NewRings};
use crate::{ConfinementError, ThreadKind};
use allowed::{
    CONTROL, DEVICE_CLIENT, EVERY_THREAD, FILE_SERVER, FILE_SERVER_STARTER, FORKED_MACHINE,
    FORKING_FILE_SERVER, GATEWAY, IMAGE_CONVERTER, IMAGE_DOWNLOADER, LOADER, NEW_DEVICE, PAGER,
    PASSTHROUGH, RING_SERVER, TRACE_EXPORTER, VCPU, WORKER,
};

/// The flags of `clone` with which musl starts a thread. They permit only a thread of the same
/// process.
const NEW_THREAD: u32 = 0x7d_0f00;

/// `O_LARGEFILE` of the kernel, which has no effect on a 64-bit system. Some libraries add it to
/// the flags of each open, and `libc` defines it as zero for some of them.
#[cfg(target_arch = "x86_64")]
const LARGE_FILE: u32 = 0o10_0000;

/// `O_LARGEFILE` of the kernel, as above.
#[cfg(target_arch = "aarch64")]
const LARGE_FILE: u32 = 0o40_0000;

/// An argument of a system call.
#[derive(Clone, Copy, Debug)]
enum Argument {
    /// The first argument.
    First,
    /// The second argument.
    Second,
    /// The third argument.
    Third,
}

impl Argument {
    /// Returns the position of the argument, starting with zero.
    const fn position(self) -> u32 {
        match self {
            Self::First => 0,
            Self::Second => 1,
            Self::Third => 2,
        }
    }
}

/// A condition for a system call. It applies to the lower half of an argument, because the kernel
/// ignores the upper half of all arguments that are checked here.
#[derive(Clone, Debug)]
enum Condition {
    /// The argument has one of these values.
    IsOneOf(Argument, Vec<u32>),
    /// The argument has none of these bits.
    HasNoneOf(Argument, u32),
    /// All these arguments have these values. There is at least one.
    AreAll(Vec<(Argument, u32)>),
}

/// The third argument of `socket` for the default protocol of a kind of socket, which is TCP or
/// UDP.
const DEFAULT_PROTOCOL: (Argument, u32) = (Argument::Third, 0);

/// `IPPROTO_UDP`.
const UDP: u32 = libc::IPPROTO_UDP.cast_unsigned();

/// The rules of a filter: the conditions of each allowed system call, one of which must be true. A
/// system call without conditions is always allowed.
type Rules = BTreeMap<c_long, Vec<Condition>>;

/// Returns the filter program for a kind of thread.
///
/// # Errors
///
/// Fails if the rules are too long for a program.
pub(crate) fn filter(
    kind: ThreadKind,
    host_sockets: HostSockets,
    new_rings: NewRings,
) -> Result<BpfProgram, ConfinementError> {
    let mut rules = of(kind);
    if host_sockets == HostSockets::Allowed {
        allow_also(&mut rules, for_host_sockets());
    }
    let trapped = match new_rings {
        NewRings::Denied => None,
        NewRings::Trapped => Some(libc::SYS_io_uring_setup),
    };
    program::compile(&rules, trapped)
}

/// Returns the rules for connecting to Unix sockets of the host.
fn for_host_sockets() -> Rules {
    Rules::from([
        (libc::SYS_connect, Vec::new()),
        (
            libc::SYS_socket,
            one_of(Argument::First, &[libc::AF_UNIX.cast_unsigned()]),
        ),
    ])
}

/// Returns the rules for a kind of thread.
fn of(kind: ThreadKind) -> Rules {
    match kind {
        ThreadKind::ForkingControl => return of_forking_control(),
        ThreadKind::HotplugControl => return of_hotplug_control(),
        ThreadKind::DeviceClient => return of_device_client(),
        ThreadKind::FileServerStarter => return of_file_server_starter(),
        _ => {}
    }
    let list = match kind {
        ThreadKind::Vcpu | ThreadKind::PassthroughVcpu => VCPU,
        ThreadKind::Worker | ThreadKind::DeviceClient => WORKER,
        ThreadKind::Loader => LOADER,
        ThreadKind::Pager => PAGER,
        ThreadKind::RingServer => RING_SERVER,
        ThreadKind::Gateway => GATEWAY,
        ThreadKind::FileServer | ThreadKind::ForkingFileServer | ThreadKind::FileServerStarter => {
            FILE_SERVER
        }
        ThreadKind::TraceExporter => TRACE_EXPORTER,
        ThreadKind::ImageConverter => IMAGE_CONVERTER,
        ThreadKind::ImageDownloader => IMAGE_DOWNLOADER,
        ThreadKind::Control | ThreadKind::HotplugControl | ThreadKind::ForkingControl => CONTROL,
    };
    let always = EVERY_THREAD.iter().chain(list);
    let mut rules: Rules = always.map(|call| (*call, Vec::new())).collect();

    let requests = requests::of(kind);
    // An empty list of conditions would allow every request.
    if !requests.is_empty() {
        rules.insert(libc::SYS_ioctl, one_of(Argument::Second, &requests));
    }
    // For duplicating a file. musl then sets the close-on-exec flag once more. Debug builds of the
    // standard library check that a file is open before they close it.
    let commands = [libc::F_DUPFD_CLOEXEC, libc::F_SETFD, libc::F_GETFD];
    let commands = commands.map(c_int::cast_unsigned);
    rules.insert(libc::SYS_fcntl, one_of(Argument::Second, &commands));
    if kind == ThreadKind::PassthroughVcpu {
        let registers = PASSTHROUGH.iter().map(|call| (*call, Vec::new()));
        allow_also(&mut rules, registers.collect());
    }
    if kind == ThreadKind::Loader {
        // For restoring the mode of a pipe after writing a snapshot to it.
        let mode = one_of(Argument::Second, &[libc::F_GETFL.cast_unsigned()]);
        allow_also(&mut rules, Rules::from([(libc::SYS_fcntl, mode)]));
        // For returning to its usual CPUs. Zero is the calling thread.
        rules.insert(libc::SYS_sched_setaffinity, one_of(Argument::First, &[0]));
    }
    // A crash report contains the name of the thread.
    let name = [libc::PR_GET_NAME.cast_unsigned()];
    rules.insert(libc::SYS_prctl, one_of(Argument::First, &name));
    for call in [libc::SYS_mmap, libc::SYS_mprotect] {
        rules.insert(call, vec![not_executable()]);
    }
    if matches!(kind, ThreadKind::Gateway | ThreadKind::RingServer) {
        allow_also(&mut rules, for_host_sockets());
    }
    if kind == ThreadKind::RingServer {
        // For finding a socket in a directory. Such a file gives no access to its content, and the
        // name cannot be that of a link.
        let flags = (libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC).cast_unsigned();
        let flags = one_of(Argument::Third, &[flags, flags | LARGE_FILE]);
        rules.insert(libc::SYS_openat, flags);
    }
    if kind == ThreadKind::TraceExporter {
        // Landlock restricts the ports of TCP, but not those of UDP and of Multipath TCP.
        let stream = libc::SOCK_STREAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK;
        let stream = (Argument::Second, stream.cast_unsigned());
        let families = [libc::AF_UNIX, libc::AF_INET, libc::AF_INET6];
        let sockets = families.map(|family| {
            let family = (Argument::First, family.cast_unsigned());
            Condition::AreAll(vec![family, stream, DEFAULT_PROTOCOL])
        });
        rules.insert(libc::SYS_socket, sockets.to_vec());
    }
    if kind == ThreadKind::ImageDownloader {
        allow_also(&mut rules, for_downloads());
    }
    if matches!(
        kind,
        ThreadKind::ImageConverter | ThreadKind::ImageDownloader
    ) {
        // For the threads of the work and their names.
        rules.insert(libc::SYS_clone, one_of(Argument::First, &[NEW_THREAD]));
        let name = one_of(Argument::First, &[libc::PR_SET_NAME.cast_unsigned()]);
        allow_also(&mut rules, Rules::from([(libc::SYS_prctl, name)]));
    }
    if kind == ThreadKind::Control {
        // For the answers of file servers. With hotplug, also for those of the ring server.
        rules.insert(libc::SYS_socketpair, vec![connected_pair()]);
    }
    if matches!(kind, ThreadKind::FileServer | ThreadKind::ForkingFileServer) {
        // A server looks for the end of its VMs after a timeout.
        let timeouts = [libc::SO_RCVTIMEO, libc::SO_SNDTIMEO].map(|timeout| {
            Condition::AreAll(vec![
                (Argument::Second, libc::SOL_SOCKET.cast_unsigned()),
                (Argument::Third, timeout.cast_unsigned()),
            ])
        });
        rules.insert(libc::SYS_setsockopt, timeouts.to_vec());
    }
    if kind == ThreadKind::ForkingFileServer {
        let calls = FORKING_FILE_SERVER.iter().map(|call| (*call, Vec::new()));
        allow_also(&mut rules, calls.collect());
        // For `fork`, but not for threads.
        let fork = one_of(Argument::First, &[libc::SIGCHLD.cast_unsigned()]);
        rules.insert(libc::SYS_clone, fork);
    }
    rules
}

/// Returns the rules of a download that depend on arguments.
fn for_downloads() -> Rules {
    let kinds = [libc::SOCK_STREAM, libc::SOCK_DGRAM];
    let flags = [libc::SOCK_CLOEXEC, libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK];
    let mut sockets = Vec::new();
    for family in [libc::AF_INET, libc::AF_INET6] {
        for (transport, flags) in kinds.into_iter().flat_map(|kind| flags.map(|f| (kind, f))) {
            let family = (Argument::First, family.cast_unsigned());
            let kind = (Argument::Second, (transport | flags).cast_unsigned());
            // The C library names the protocol of its sockets for UDP.
            let protocols: &[_] = match transport {
                libc::SOCK_DGRAM => &[DEFAULT_PROTOCOL, (Argument::Third, UDP)],
                _ => &[DEFAULT_PROTOCOL],
            };
            let conditions = protocols
                .iter()
                .map(|protocol| Condition::AreAll(vec![family, kind, *protocol]));
            sockets.extend(conditions);
        }
    }
    let changing = libc::O_ACCMODE | libc::O_CREAT | libc::O_TRUNC;
    let read_only = |flags| vec![Condition::HasNoneOf(flags, changing.cast_unsigned())];
    Rules::from([
        (libc::SYS_socket, sockets),
        #[cfg(target_arch = "x86_64")]
        (libc::SYS_open, read_only(Argument::Second)),
        (libc::SYS_openat, read_only(Argument::Third)),
    ])
}

/// Returns the rules of a worker for devices in other processes.
fn of_device_client() -> Rules {
    let mut rules = of(ThreadKind::Worker);
    let calls = DEVICE_CLIENT.iter().map(|call| (*call, Vec::new()));
    allow_also(&mut rules, calls.collect());
    // For a second connection, whose other end is passed.
    rules.insert(libc::SYS_socketpair, vec![connected_pair()]);
    rules
}

/// Returns the rules of a file server starter: those of the file servers that it forks, and those
/// for their confinement.
fn of_file_server_starter() -> Rules {
    let mut rules = of(ThreadKind::ForkingFileServer);
    let calls = FILE_SERVER_STARTER.iter().map(|call| (*call, Vec::new()));
    allow_also(&mut rules, calls.collect());
    let privileges = [libc::PR_SET_NO_NEW_PRIVS.cast_unsigned()];
    // For checking the flags with which a client has opened a directory.
    let flags = [libc::F_GETFL.cast_unsigned()];
    let conditions = [
        (libc::SYS_prctl, one_of(Argument::First, &privileges)),
        (libc::SYS_fcntl, one_of(Argument::Second, &flags)),
    ];
    allow_also(&mut rules, Rules::from(conditions));
    rules
}

/// Returns the rules of the control thread of a VM with hotplug: those of the threads that it
/// creates, and those for creating a device.
fn of_hotplug_control() -> Rules {
    let mut rules = of(ThreadKind::Control);
    allow_also(&mut rules, of(ThreadKind::Worker));
    allow_also(&mut rules, for_new_devices());
    rules
}

/// Returns the rules for creating a device and its threads.
fn for_new_devices() -> Rules {
    let mut rules: Rules = NEW_DEVICE.iter().map(|call| (*call, Vec::new())).collect();
    // A new thread changes only its own attributes.
    let attributes = [
        libc::PR_SET_NAME,
        libc::PR_SET_NO_NEW_PRIVS,
        libc::PR_SET_TIMERSLACK,
    ];
    rules.extend([
        (libc::SYS_clone, one_of(Argument::First, &[NEW_THREAD])),
        (
            libc::SYS_prctl,
            one_of(Argument::First, &attributes.map(c_int::cast_unsigned)),
        ),
        (
            libc::SYS_ioctl,
            one_of(
                Argument::Second,
                &[requests::HOST_DEVICE_SETUP, requests::VHOST_CONNECT].concat(),
            ),
        ),
        // For checking the access mode of files that a client has passed.
        (
            libc::SYS_fcntl,
            one_of(Argument::Second, &[libc::F_GETFL.cast_unsigned()]),
        ),
    ]);
    rules
}

/// Returns the rules of the control thread of a forkable VM: those of every thread of a VM, and
/// those for creating a VM.
fn of_forking_control() -> Rules {
    // In a forked process, this filter also runs for each system call of a vCPU. The requests of a
    // vCPU therefore come first.
    let mut rules = of(ThreadKind::Vcpu);
    for kind in [ThreadKind::HotplugControl, ThreadKind::Loader] {
        allow_also(&mut rules, of(kind));
    }
    let calls = FORKED_MACHINE.iter().map(|call| (*call, Vec::new()));
    allow_also(&mut rules, calls.collect());
    let fork = libc::SIGCHLD.cast_unsigned();
    let new = [
        (libc::SYS_clone, one_of(Argument::First, &[fork])),
        (
            libc::SYS_ioctl,
            one_of(Argument::Second, requests::KVM_NEW_MACHINE),
        ),
    ];
    allow_also(&mut rules, new.into_iter().collect());
    rules
}

/// Returns the condition for a pair of connected Unix sockets. A pair of datagram sockets is
/// forbidden, because each of them could also send messages to other sockets of the host.
fn connected_pair() -> Condition {
    let stream = libc::SOCK_STREAM | libc::SOCK_CLOEXEC;
    Condition::AreAll(vec![
        (Argument::First, libc::AF_UNIX.cast_unsigned()),
        (Argument::Second, stream.cast_unsigned()),
    ])
}

/// Extends `rules` to allow everything that `more` allows.
fn allow_also(rules: &mut Rules, more: Rules) {
    for (call, conditions) in more {
        match rules.entry(call) {
            Entry::Vacant(entry) => {
                entry.insert(conditions);
            }
            // A call without conditions is always allowed.
            Entry::Occupied(mut entry) if conditions.is_empty() => entry.get_mut().clear(),
            Entry::Occupied(entry) if entry.get().is_empty() => {}
            Entry::Occupied(mut entry) => entry.get_mut().extend(conditions),
        }
    }
}

/// Returns conditions that allow a call if an argument has one of these values.
fn one_of(argument: Argument, values: &[u32]) -> Vec<Condition> {
    vec![Condition::IsOneOf(argument, values.to_vec())]
}

/// Returns a condition that allows `mmap` and `mprotect` only without `PROT_EXEC`.
fn not_executable() -> Condition {
    Condition::HasNoneOf(Argument::Third, libc::PROT_EXEC.cast_unsigned())
}
