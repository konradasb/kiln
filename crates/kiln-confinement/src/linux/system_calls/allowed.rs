//! The system calls that each kind of thread may use with any arguments.
//!
//! `system_calls.rs` adds the calls that are limited to certain arguments.
//!
//! On every host, Kiln uses musl and the standard library of the pinned toolchain. The lists
//! contain only the variants of a call that these issue: sleeping is `clock_nanosleep`, and `dup2`
//! is a system call only on x86-64.

use libc::c_long;

/// System calls of every thread, for memory, locks, open files and exit. This includes the crash
/// handler, which reports the location of a crash and restores the default action of the signal.
/// Before Linux 6.4, it asks with `ppoll` whether a pipe accepts the report. A compromised thread
/// gains nothing from these calls, because it can already write to the memory of all other threads.
pub(super) const EVERY_THREAD: &[c_long] = &[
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
    libc::SYS_ppoll,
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
pub(super) const VCPU: &[c_long] = &[
    libc::SYS_epoll_ctl,
    libc::SYS_eventfd2,
    libc::SYS_rt_sigtimedwait,
    libc::SYS_timer_delete,
];

/// Additional system calls of a vCPU that accesses registers of PCI devices of the host.
pub(super) const PASSTHROUGH: &[c_long] = &[libc::SYS_pread64, libc::SYS_pwrite64];

/// Additional system calls of a worker. It waits for files, moves data between them and the guest,
/// and frees the space of the oldest console output.
pub(super) const WORKER: &[c_long] = &[
    libc::SYS_accept4,
    libc::SYS_epoll_ctl,
    libc::SYS_epoll_pwait,
    libc::SYS_epoll_pwait2,
    libc::SYS_fallocate,
    libc::SYS_fdatasync,
    libc::SYS_getrandom,
    libc::SYS_io_uring_enter,
    libc::SYS_lseek,
    libc::SYS_preadv,
    libc::SYS_pwritev,
    libc::SYS_readv,
    libc::SYS_recvfrom,
    libc::SYS_sendto,
    libc::SYS_shutdown,
];

/// Additional system calls of a worker for devices in other processes. It passes files, and
/// receives and compares them.
pub(super) const DEVICE_CLIENT: &[c_long] =
    &[libc::SYS_fstat, libc::SYS_recvmsg, libc::SYS_sendmsg];

/// Additional system calls of the loader:
///
/// - It reads boot images from open files, and reads them again if the VM restarts.
/// - It writes snapshots, including copies of disk overlays, to open files and pipes. It syncs
///   files in the background with asynchronous I/O, which can only access open files.
/// - It generates random IDs for trace spans and, on aarch64, the random seed in the device tree of
///   a rebooted guest.
/// - It compares the process ID, because the host's page table file belongs to one process. In a
///   forked process, it finds the used memory with `mincore`, if the host has no swap space.
pub(super) const LOADER: &[c_long] = &[
    libc::SYS_clock_nanosleep,
    libc::SYS_copy_file_range,
    libc::SYS_fdatasync,
    libc::SYS_fstat,
    libc::SYS_fsync,
    libc::SYS_ftruncate,
    libc::SYS_getpid,
    libc::SYS_getrandom,
    libc::SYS_io_destroy,
    libc::SYS_io_getevents,
    libc::SYS_io_setup,
    libc::SYS_io_submit,
    libc::SYS_lseek,
    libc::SYS_mincore,
    libc::SYS_pread64,
    libc::SYS_pwrite64,
    libc::SYS_sync_file_range,
    libc::SYS_sysinfo,
];

/// Additional system calls of the pager. It waits for page faults, reads open files, and
/// communicates with a memory server over an existing connection. A new connection after a restart
/// of the server requires [`HostSockets::Allowed`](crate::linux::HostSockets::Allowed).
pub(super) const PAGER: &[c_long] = &[libc::SYS_pread64, libc::SYS_recvmsg, libc::SYS_sendmsg];

/// Additional system calls of the control thread:
///
/// - It serves API clients, and reports the process ID to them. After the refusal of a request it
///   shuts down its side of the connection, and reads the rest of the request.
/// - It interrupts the vCPUs with timers, which reach only threads of this process.
/// - It creates the timers for the deadline of a VM: one that it waits for as a file, and one that
///   kills this process.
/// - It disconnects devices, and removes their sockets.
/// - It creates new event files when a VM restarts.
/// - It receives the files of a snapshot from a client, and generates a random snapshot ID.
/// - It finds the memory that a restored guest has used, and the resident part of free memory.
/// - It resizes disks. The new size of a disk with an overlay is in the header of the overlay.
/// - It asks file servers for their state, and sends them a socket for the answer.
pub(super) const CONTROL: &[c_long] = &[
    libc::SYS_accept4,
    libc::SYS_epoll_ctl,
    libc::SYS_eventfd2,
    libc::SYS_fstat,
    libc::SYS_ftruncate,
    libc::SYS_getpid,
    libc::SYS_getrandom,
    libc::SYS_lseek,
    libc::SYS_mincore,
    libc::SYS_pread64,
    libc::SYS_pwrite64,
    libc::SYS_recvfrom,
    libc::SYS_recvmsg,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_rmdir,
    libc::SYS_sendmsg,
    libc::SYS_sendto,
    libc::SYS_shutdown,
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
/// `io_uring` that can access only these. It closes the files through a ring of its own. It checks
/// a received listener with `statx`, which can avoid a wait for storage. It also connects to a disk
/// server: it checks the type of the socket for the result, finds the other socket, connects, and
/// sends the connection to the VM.
pub(super) const RING_SERVER: &[c_long] = &[
    libc::SYS_fstat,
    libc::SYS_getsockopt,
    libc::SYS_io_uring_enter,
    libc::SYS_io_uring_register,
    libc::SYS_io_uring_setup,
    libc::SYS_recvmsg,
    libc::SYS_sendmsg,
    libc::SYS_sendto,
    libc::SYS_statx,
];

/// Additional system calls of a gateway. It accepts connections, opens a connection to the VM for
/// each of them, forwards data, and reads errors of sockets. Encryption requires random numbers.
pub(super) const GATEWAY: &[c_long] = &[
    libc::SYS_accept4,
    libc::SYS_getrandom,
    libc::SYS_getsockopt,
    libc::SYS_recvfrom,
    libc::SYS_sendto,
    libc::SYS_shutdown,
];

/// Additional system calls of a file server. It performs the file operations of a guest, and
/// communicates with its VM over a socket.
pub(super) const FILE_SERVER: &[c_long] = &[
    libc::SYS_fallocate,
    libc::SYS_fchmod,
    libc::SYS_fchownat,
    libc::SYS_fdatasync,
    libc::SYS_fgetxattr,
    libc::SYS_flistxattr,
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
    libc::SYS_statx,
    libc::SYS_symlinkat,
    libc::SYS_syncfs,
    libc::SYS_unlinkat,
    libc::SYS_utimensat,
];

/// Additional system calls of a file server that forks together with its VM. The new process closes
/// the files of the other one.
pub(super) const FORKING_FILE_SERVER: &[c_long] = &[
    libc::SYS_close_range,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_fork,
    libc::SYS_set_tid_address,
];

/// Additional system calls of a file server starter. It waits for requests, and for the exit of the
/// processes that it forks. Each of them inherits its filter, and confines itself to a shared
/// directory: it replaces its standard streams, changes its root directory, drops capabilities, and
/// applies the narrower rules of a file server.
pub(super) const FILE_SERVER_STARTER: &[c_long] = &[
    libc::SYS_capget,
    libc::SYS_capset,
    libc::SYS_chroot,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_dup2,
    #[cfg(target_arch = "aarch64")]
    libc::SYS_dup3,
    libc::SYS_fchdir,
    libc::SYS_landlock_add_rule,
    libc::SYS_landlock_create_ruleset,
    libc::SYS_landlock_restrict_self,
    libc::SYS_pidfd_open,
    libc::SYS_seccomp,
];

/// Additional system calls of a trace exporter. It waits for spans, connects to the collector,
/// sends them, and sleeps before a repetition.
pub(super) const TRACE_EXPORTER: &[c_long] = &[
    libc::SYS_clock_nanosleep,
    libc::SYS_connect,
    libc::SYS_getsockopt,
    libc::SYS_recvfrom,
    libc::SYS_sendto,
];

/// Additional system calls of the conversion of a container image. It reads the layers, writes the
/// disk, and frees the space of removed files.
pub(super) const IMAGE_CONVERTER: &[c_long] = &[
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
pub(super) const IMAGE_DOWNLOADER: &[c_long] = &[
    libc::SYS_bind,
    libc::SYS_clock_nanosleep,
    libc::SYS_connect,
    libc::SYS_ftruncate,
    libc::SYS_getrandom,
    libc::SYS_getsockname,
    libc::SYS_getsockopt,
    libc::SYS_lseek,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_poll,
    libc::SYS_pwrite64,
    libc::SYS_readv,
    libc::SYS_recvfrom,
    libc::SYS_recvmsg,
    libc::SYS_sendmsg,
    libc::SYS_sendto,
    libc::SYS_setsockopt,
];

/// Additional system calls for creating a device in a confined process. The creator starts the
/// threads of the device, which apply their own, narrower rules. It passes the files of a disk to
/// the process that creates its rings.
pub(super) const NEW_DEVICE: &[c_long] = &[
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
pub(super) const FORKED_MACHINE: &[c_long] = &[
    libc::SYS_close_range,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_dup2,
    #[cfg(target_arch = "aarch64")]
    libc::SYS_dup3,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_fork,
    libc::SYS_fsync,
    libc::SYS_pipe2,
    libc::SYS_set_tid_address,
    libc::SYS_setsid,
    libc::SYS_signalfd4,
];
