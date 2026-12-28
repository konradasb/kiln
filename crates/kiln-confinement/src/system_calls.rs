//! System call rules of each kind of thread.
//!
//! The rules come from traces of the threads while Linux guests used every device. They
//! deliberately omit every call that opens a file, starts a program or thread, makes memory
//! executable, or creates an `io_uring`, whose requests bypass the filter. VMs that are forkable or
//! support hotplug are an exception for threads (decisions 0059 and 0135). Another process creates
//! their rings (decision 0214).

mod program;
mod requests;

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use libc::{c_int, c_long};
use seccompiler::BpfProgram;

use crate::{ConfinementError, HostSockets, NewRings, ThreadKind};

/// System calls of every thread, for memory, locks, open files and exit. This includes the crash
/// handler, which reports the location of a crash and restores the default action of the signal. A
/// compromised thread gains nothing from these calls, because it can already write to the memory of
/// all other threads.
const EVERY_THREAD: &[c_long] = &[
    libc::SYS_brk,
    libc::SYS_clock_gettime,
    libc::SYS_close,
    libc::SYS_exit,
    libc::SYS_exit_group,
    libc::SYS_flock,
    libc::SYS_futex,
    libc::SYS_gettid,
    libc::SYS_madvise,
    libc::SYS_mremap,
    libc::SYS_munmap,
    libc::SYS_pwritev2,
    libc::SYS_read,
    libc::SYS_restart_syscall,
    libc::SYS_rt_sigaction,
    libc::SYS_rt_sigprocmask,
    libc::SYS_rt_sigreturn,
    libc::SYS_sched_yield,
    libc::SYS_sigaltstack,
    libc::SYS_write,
    libc::SYS_writev,
];

/// Additional system calls of a vCPU. It consumes the signal that interrupts it, and deletes the
/// timer that sends the signal if nothing can use the timer. When a driver
/// activates a device, the vCPU registers the files of the device with the workers, and creates the
/// interrupt events for a back end outside the process.
const VCPU: &[c_long] = &[
    libc::SYS_epoll_ctl,
    libc::SYS_eventfd2,
    libc::SYS_rt_sigtimedwait,
    libc::SYS_timer_delete,
];

/// Additional system calls of a vCPU that accesses registers of PCI devices of the host.
const PASSTHROUGH: &[c_long] = &[libc::SYS_pread64, libc::SYS_pwrite64];

/// Additional system calls of a worker. It waits for files, moves data between them and the guest,
/// and frees the space of the oldest console output.
const WORKER: &[c_long] = &[
    libc::SYS_accept4,
    libc::SYS_epoll_ctl,
    libc::SYS_epoll_pwait,
    libc::SYS_epoll_pwait2,
    libc::SYS_fallocate,
    libc::SYS_fdatasync,
    libc::SYS_getrandom,
    libc::SYS_io_uring_enter,
    libc::SYS_lseek,
    libc::SYS_ppoll,
    libc::SYS_preadv,
    libc::SYS_pwritev,
    libc::SYS_readv,
    libc::SYS_recvfrom,
    libc::SYS_sendto,
    libc::SYS_shutdown,
];

/// Additional system calls of a worker for devices in other processes. It passes files, and
/// receives and compares them.
const DEVICE_CLIENT: &[c_long] = &[libc::SYS_fstat, libc::SYS_recvmsg, libc::SYS_sendmsg];

/// Additional system calls of the loader:
///
/// - It reads boot images from open files, and reads them again if the VM restarts.
/// - It writes snapshots, including copies of disk overlays, to open files and pipes. It syncs two
///   files at the same time with asynchronous I/O, which can only access open files.
/// - It generates random IDs for trace spans and, on aarch64, the random seed in the device tree of
///   a rebooted guest.
/// - It compares the process ID, because the host's page table file belongs to one process. In a
///   forked process, it finds the used memory with `mincore`, if the host has no swap space.
const LOADER: &[c_long] = &[
    libc::SYS_clock_nanosleep,
    libc::SYS_copy_file_range,
    libc::SYS_fdatasync,
    libc::SYS_fstat,
    libc::SYS_fsync,
    libc::SYS_ftruncate,
    libc::SYS_getdents64,
    libc::SYS_getpid,
    libc::SYS_getrandom,
    libc::SYS_io_destroy,
    libc::SYS_io_getevents,
    libc::SYS_io_setup,
    libc::SYS_io_submit,
    libc::SYS_lseek,
    libc::SYS_mincore,
    libc::SYS_nanosleep,
    libc::SYS_ppoll,
    libc::SYS_pread64,
    libc::SYS_pwrite64,
    libc::SYS_sync_file_range,
    libc::SYS_sysinfo,
];

/// Additional system calls of the pager. It waits for page faults, reads open files, and
/// communicates with a memory server over an existing connection. A new connection after a restart
/// of the server requires [`HostSockets::Allowed`].
const PAGER: &[c_long] = &[
    libc::SYS_ppoll,
    libc::SYS_pread64,
    libc::SYS_recvmsg,
    libc::SYS_sendmsg,
];

/// Additional system calls of the control thread:
///
/// - It serves API clients, and reports the process ID to them.
/// - It interrupts the vCPUs with timers, which reach only threads of this process.
/// - It creates the timers for the deadline of a VM: one that it waits for as a file, and one that
///   kills this process.
/// - It disconnects devices, and removes their sockets.
/// - It creates new event files when a VM restarts.
/// - It receives the files of a snapshot from a client, and generates a random snapshot ID.
/// - It finds the memory that a restored guest has used, and the resident part of free memory.
/// - It resizes disks. The new size of a disk with an overlay is in the header of the overlay.
/// - It asks file servers for their state, and sends them a socket for the answer.
const CONTROL: &[c_long] = &[
    libc::SYS_accept4,
    libc::SYS_epoll_ctl,
    libc::SYS_eventfd2,
    libc::SYS_fstat,
    libc::SYS_ftruncate,
    libc::SYS_getpid,
    libc::SYS_getrandom,
    libc::SYS_lseek,
    libc::SYS_mincore,
    libc::SYS_ppoll,
    libc::SYS_pread64,
    libc::SYS_pwrite64,
    libc::SYS_recvfrom,
    libc::SYS_recvmsg,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_rmdir,
    libc::SYS_sendmsg,
    libc::SYS_sendto,
    libc::SYS_timer_create,
    libc::SYS_timer_delete,
    libc::SYS_timer_settime,
    libc::SYS_timerfd_create,
    libc::SYS_timerfd_settime,
    libc::SYS_unlinkat,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_unlink,
];

/// Additional system calls of a ring server. It receives the files of a disk, and creates an
/// `io_uring` that can access only these. It also connects to a disk server: it changes its working
/// directory to that of the socket, connects, and sends the connection to the VM.
const RING_SERVER: &[c_long] = &[
    libc::SYS_fchdir,
    libc::SYS_io_uring_register,
    libc::SYS_io_uring_setup,
    libc::SYS_ppoll,
    libc::SYS_recvmsg,
    libc::SYS_sendmsg,
    libc::SYS_sendto,
];

/// Additional system calls of a gateway. It accepts connections, opens a connection to the VM for
/// each of them, and forwards data. Encryption requires random numbers.
const GATEWAY: &[c_long] = &[
    libc::SYS_accept4,
    libc::SYS_getrandom,
    libc::SYS_ppoll,
    libc::SYS_recvfrom,
    libc::SYS_sendto,
    libc::SYS_shutdown,
];

/// Additional system calls of a file server. It performs the file operations of a guest,
/// communicates with its VM over a socket, and forks together with the VM.
const FILE_SERVER: &[c_long] = &[
    libc::SYS_close_range,
    libc::SYS_fallocate,
    libc::SYS_fchmod,
    libc::SYS_fchownat,
    libc::SYS_fdatasync,
    libc::SYS_fgetxattr,
    libc::SYS_flistxattr,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_fork,
    libc::SYS_fremovexattr,
    libc::SYS_fsetxattr,
    libc::SYS_fstat,
    libc::SYS_fstatfs,
    libc::SYS_fsync,
    libc::SYS_ftruncate,
    libc::SYS_getdents64,
    libc::SYS_linkat,
    libc::SYS_lseek,
    libc::SYS_mkdirat,
    libc::SYS_mknodat,
    libc::SYS_newfstatat,
    libc::SYS_openat,
    libc::SYS_pread64,
    libc::SYS_pwrite64,
    libc::SYS_readlinkat,
    libc::SYS_recvfrom,
    libc::SYS_recvmsg,
    libc::SYS_renameat2,
    libc::SYS_sendmsg,
    libc::SYS_sendto,
    libc::SYS_set_tid_address,
    libc::SYS_statx,
    libc::SYS_symlinkat,
    libc::SYS_syncfs,
    libc::SYS_unlinkat,
    libc::SYS_utimensat,
];

/// Additional system calls of a file server starter. It waits for requests, and for the exit of the
/// processes that it forks. Each of them inherits its filter, and confines itself to a shared
/// directory: it replaces its standard streams, changes its root directory, drops capabilities, and
/// applies the narrower rules of a file server.
const FILE_SERVER_STARTER: &[c_long] = &[
    libc::SYS_capget,
    libc::SYS_capset,
    libc::SYS_chroot,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_dup2,
    libc::SYS_dup3,
    libc::SYS_fchdir,
    libc::SYS_landlock_add_rule,
    libc::SYS_landlock_create_ruleset,
    libc::SYS_landlock_restrict_self,
    libc::SYS_pidfd_open,
    libc::SYS_ppoll,
    libc::SYS_seccomp,
];

/// Additional system calls of a trace exporter. It waits for spans, connects to the collector,
/// sends them, and sleeps before a repetition.
const TRACE_EXPORTER: &[c_long] = &[
    libc::SYS_clock_nanosleep,
    libc::SYS_connect,
    libc::SYS_getsockopt,
    libc::SYS_nanosleep,
    libc::SYS_ppoll,
    libc::SYS_recvfrom,
    libc::SYS_sendto,
];

/// Additional system calls of the conversion of a container image. It reads the layers, writes the
/// disk, and frees the space of removed files.
const IMAGE_CONVERTER: &[c_long] = &[
    libc::SYS_fallocate,
    libc::SYS_ftruncate,
    libc::SYS_getrandom,
    libc::SYS_lseek,
    libc::SYS_pread64,
    libc::SYS_pwrite64,
];

/// Additional system calls of the download of a container image:
///
/// - It resolves names of hosts with the C library, which reads two files, and asks a name server
///   over UDP or TCP.
/// - It connects to servers, and transfers data in several threads. Encryption requires random
///   numbers.
/// - It writes the layers, reads the parts from an earlier download, and empties a file before a
///   repetition.
/// - It sleeps before a repetition.
const IMAGE_DOWNLOADER: &[c_long] = &[
    libc::SYS_bind,
    libc::SYS_clock_nanosleep,
    libc::SYS_connect,
    libc::SYS_ftruncate,
    libc::SYS_getrandom,
    libc::SYS_getsockname,
    libc::SYS_getsockopt,
    libc::SYS_lseek,
    libc::SYS_nanosleep,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_poll,
    libc::SYS_ppoll,
    libc::SYS_pwrite64,
    libc::SYS_readv,
    libc::SYS_recvfrom,
    libc::SYS_recvmsg,
    libc::SYS_sendmsg,
    libc::SYS_sendto,
    libc::SYS_setsockopt,
    libc::SYS_shutdown,
];

/// Additional system calls for creating a device in a confined process. The creator starts the
/// threads of the device, which apply their own, narrower rules. It passes the files of a disk to
/// the process that creates its rings.
const NEW_DEVICE: &[c_long] = &[
    libc::SYS_capget,
    libc::SYS_capset,
    libc::SYS_epoll_create1,
    libc::SYS_fstatfs,
    libc::SYS_landlock_create_ruleset,
    libc::SYS_landlock_restrict_self,
    libc::SYS_seccomp,
    libc::SYS_sendmsg,
];

/// Additional system calls of the control thread of a forkable VM:
///
/// - It freezes disk overlays, creates new ones, and makes the file servers fork.
/// - In the new process, it creates a VM with its threads, and new standard streams, a signal file
///   and a session.
const FORKED_MACHINE: &[c_long] = &[
    libc::SYS_close_range,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_dup2,
    libc::SYS_dup3,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_fork,
    libc::SYS_fsync,
    libc::SYS_pipe2,
    libc::SYS_set_tid_address,
    libc::SYS_setsid,
    libc::SYS_signalfd4,
    libc::SYS_timer_create,
];

/// The flags of `clone` with which musl starts a thread. They permit only a thread of the same
/// process.
const NEW_THREAD: u32 = 0x7d_0f00;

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
        ThreadKind::FileServer | ThreadKind::FileServerStarter => FILE_SERVER,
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
    if kind == ThreadKind::FileServer {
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
    let mut rules = of(ThreadKind::FileServer);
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
