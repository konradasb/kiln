# kiln-confinement

Seccomp filters, Landlock rules and capabilities for each kind of thread, and a sandbox profile on
macOS.

**Used by** `kiln-vmm`, `kiln-event-loop`, `kiln-file-server`, `kiln-trace-exporter`,
`kiln-image-store`, `kiln-command-line`, `kiln-block`, `kiln-served-image`, `kiln-shared-directory`,
`kiln-vhost-user` · **Works on** Linux, and with other means on [macOS](#macos) · **Uses `unsafe`**
for calls of another process, and for the installation of a sandbox profile

## The problem

The guest is untrusted, and the code that parses its requests can have bugs. A guest that exploits
such a bug executes its own code in a thread of the VMM. The Linux kernel then offers this code more
than 350 system calls: to open files, start programs, connect to other hosts, or exploit a bug in
the kernel itself.

A thread of a VMM needs few of them, and the kernel can deny the rest:

| Thread | Task | Allowed system calls |
|---|---|---:|
| `Vcpu` | runs the guest and emulates device registers | 31 |
| `PassthroughVcpu` | the same, in a VM with PCI devices of the host or with hotplug | 33 |
| `Pager` | loads the memory of a restored guest | 30 |
| `Worker` | processes the queues of devices | 42 |
| `Loader` | loads boot images, writes snapshots | 46 |
| `Control` | handles events, serves the API | 52 |
| `HotplugControl` | the same, for a VM with hotplug | 68 |
| `ForkingControl` | the same, for a VM that can fork | 86 |
| `Gateway` | forwards remote API connections; no guest in the process | 35 |
| `RingServer` | creates the rings of a confined VM, and connects to its disk servers, in a separate process | 39 |
| `FileServer` | serves a shared directory in a separate process | 59 |
| `ForkingFileServer` | the same, for a VM that can fork | 63 |
| `FileServerStarter` | starts the file servers of shared directories that are added to a running VM, in a separate process | 73 |
| `TraceExporter` | sends trace spans to a collector; no guest in the process | 32 |
| `ImageConverter` | converts a container image to a disk; no guest in the process | 33 |
| `ImageDownloader` | downloads a container image; no guest in the process | 47 |

The numbers are for x86-64. On aarch64, Linux lacks some old system calls, such as `fork` and
`unlink`, and KVM has other requests for the vCPU state. For `ioctl`, `mmap`, `socket` and some
other system calls, only certain arguments are allowed.

The protection costs little. Linux needs about 0.17 ms to install a filter (Intel Pentium J5040,
Linux 6.12, with the function tracer), and the threads of a VM install theirs in parallel. A filter
is a binary search for the number of the system call, which halves the time compared with a list
([0171](../../docs/decisions/0171-binary-search-in-seccomp-filters.md)). An access to an I/O port
that Kiln emulates took 3.37 µs instead of 3.12 µs without a filter (medians of 15 interleaved runs
on the same processor, measured with such a list). Most device accesses, such as doorbells, are
handled in the kernel and are not affected.

## Background: seccomp, Landlock and capabilities

**seccomp.** A thread can install a filter, a small program that the kernel runs at the start of
each system call. The filter sees the number of the system call and its arguments, and decides
whether the call proceeds, fails, or kills the process. Nobody can remove a filter, and threads and
programs started later inherit it.

**The limit of a filter** is that it sees arguments as numbers. For `unlink("/a/b")`, it sees only
the address of the path. The path itself can change after the check, so no filter can examine it.

**Landlock** closes this gap. A thread gives up its access to files except in certain directories.
The kernel checks this where it resolves the path. Newer versions of Landlock cover TCP ports and
abstract Unix sockets too. Like seccomp, Landlock needs no privileges and cannot be undone.

**Capabilities** divide the power of root into parts, such as `CAP_NET_ADMIN` for the configuration
of networks. The kernel checks them for each thread, and a thread can give them up permanently.

**Open files are not affected** by either mechanism. A confined thread can continue to use a disk
image that was opened before.

## How it works

Kiln opens everything that a VM needs before the guest runs: disks, tap devices, sockets, KVM. Then
each thread confines itself, before it processes any input from the guest:

```mermaid
sequenceDiagram
    participant P as VM process
    participant T as new thread
    participant K as kernel
    P->>P: open disks, tap devices and KVM
    P->>P: Confinement::new(kind)
    P->>T: start
    T->>K: apply the Landlock rules
    T->>K: drop capabilities
    T->>K: install the seccomp filter
    Note over T: from here on, the thread serves the guest
    T->>K: openat("/etc/shadow")
    K-->>P: SIGSYS kills the process
```

**No thread can do any of the following**, except for the special kinds below:

- open a file, or start a program;
- start a thread or a process;
- map executable memory, or make memory executable;
- use IP sockets, or connect to Unix sockets of the host;
- create an `io_uring`. The kernel does not run the filter for requests in a ring. Kiln creates the
  ring of a disk before the confinement, or in another process, and restricts it to the files of
  that disk, and to the operations that a disk needs.

**A violation kills the whole process.** An error code instead would leave a compromised thread
running, and would hide mistakes in the rules.

**The Landlock rules deny every path.** The only exception in the VM process is the control thread.
It may remove files from the directories that contain the VM's sockets, and the runtime directory of
the VM.

**A process of root loses most capabilities.** The threads of a VM keep at most two:

- `CAP_IPC_LOCK`, because the guest memory that PCI devices of the host access is pinned;
- `CAP_DAC_OVERRIDE`, in the threads that remove or connect to Unix sockets, which can belong to
  other users.

In a jail, the process has no capabilities from the start.

**The rules cannot be disabled.** There is no option for it, so all tests run with the rules.

**The rules do not replace a jail.** All threads share the memory of the process, so an attacker in
one thread has the permissions of all of them. Without a jail, this can include connections to all
Unix sockets that the user of the process can access. The [threat
model](../../docs/threat-model.md#vms-without-a-jail) lists what remains reachable.

**Connections to the host are a separate permission.** `Confinement::with_host_sockets` allows a
thread to connect to Unix sockets. The kernel cannot restrict the paths, so only these threads get
the permission: the worker of a vsock device with `host_ports`, the threads that reconnect to a
vhost-user back end, a disk server or a memory server, and the control thread of a forkable VM whose
children may contain such a thread. A disk or a vhost-user device that was added to a running VM
does not need the permission: the ring server connects to its server.

**Some calls go to another process.** The control thread of a forkable VM, or of one with hotplug,
needs rings for new disks. Its filter passes `io_uring_setup` to the
[ring server](../kiln-block/README.md#the-ring-server), which answers with a restricted ring.
`Confinement::apply_with_trapped_rings` returns the listener for these calls.

**Ten special kinds** need more:

- **`HotplugControl`.** The control thread of a VM with `lifecycle.hotplug` creates the devices that
  a client adds. It may therefore start threads, and it has the permissions of a worker, because a
  new worker inherits its filter. The requests of VFIO that configure a PCI device of the host are
  allowed too, but apply only to files that a client has passed.
- **`ForkingControl`.** A forked process inherits the filter of the thread that called `fork`, and a
  filter can only become narrower. This thread is therefore allowed everything that the threads of
  the forked VM need, including the creation of threads. The spec must request this with
  `lifecycle.forkable`. This thread cannot open files either.
- **`DeviceClient`.** The thread of a [vhost-user device](../kiln-vhost-user/README.md), a [shared
  directory](../kiln-shared-directory/README.md) or a [disk server](../kiln-served-image/README.md)
  is a worker that also passes or receives files over Unix sockets. All except the shared directory
  reconnect if the other process restarts.
- **`RingServer`.** This process creates the rings of a confined VM. It accepts any files from the
  VM, and restricts each ring to them. A ring of its own closes these files. It also connects to Unix sockets for the VM, but only in a
  directory that the VM process has open.
- **`FileServer`.** This process opens files on behalf of the guest. Landlock limits it to the
  shared directory, and it has no access to guest memory. The only socket options that it can set are
  timeouts.
- **`ForkingFileServer`.** The server of a forkable VM also forks itself for each child of the VM.
- **`FileServerStarter`.** This process of a VM with `lifecycle.hotplug` forks a file server for
  each shared directory that a client adds. The file servers inherit its filter, and Landlock rules
  would apply to them too, so it has the permissions of a forking file server, no Landlock rules,
  and `CAP_SYS_CHROOT`. It has no access to guest memory, and serves only directories that a client has
  opened. It also calls `pidfd_open`, to count the file servers that run ([the
  starter](../kiln-file-server/README.md#directories-for-a-running-vm)).
- **`TraceExporter`.** This process receives spans from the VM process and connects to a collector
  ([tracing](../../docs/tracing.md)). The filter allows only stream sockets, and Landlock only the
  TCP port of the collector.
- **`ImageConverter`.** This process decompresses the layers of an untrusted image in several
  threads, so it may start threads.
- **`ImageDownloader`.** This process connects to registries and storage services, whose addresses
  and ports it learns only from their responses. It may therefore connect to any TCP port. The C
  library resolves names with UDP sockets and two files. The filter allows opening files for reading
  only, and Landlock allows only `/etc/hosts` and `/etc/resolv.conf`.

**One C library.** `malloc`, `pthread_create` and other library functions issue system calls that
differ between C libraries. The rules match musl, and the crate does not compile for any other.

## macOS

macOS has neither seccomp nor Landlock, and confines only whole processes. Its *sandbox* checks the
operations of a process in the kernel, against a *profile*: a list of rules in a text format. The
system services of macOS and browsers such as Chromium use such profiles.

The control thread installs the profile where it would confine itself on Linux, with
`sandbox_init`. The profile applies immediately to all threads, including those that exist already,
and to all processes that they start. The other kinds of threads therefore have no rules of their
own. Everything is denied, except for:

- the use of files and sockets that are open already. For a file that is open only for writing,
  `fstat` is denied, so `kiln-vmm` derives its size from seeks;
- the removal of the VM's own files, each by its exact path;
- connections to the Unix sockets in `vsock.host_ports`, each by its exact path, and for `kiln
  expose` to the API socket of the VM;
- the creation of processes, if the VM can be forked. A child inherits the profile, and cannot start
  another program;
- the restoration of the terminal's settings. The request that simulates input for the shell stays
  denied;
- the target of symbolic links and the size of a page, which the C library reads;
- information about the process itself, such as the number of its threads.

`(deny default)` does not cover the list of processes, information about them, and the properties of
devices, such as the serial number of the Mac. Every profile therefore denies them with rules of
their own. [`tests/profile_probes.rs`](tests/profile_probes.rs) tests this for each profile.

**File servers.** The process of a file server has a profile of its own. It can read and change the
files below the path of its directory, and nothing outside, also not with a descriptor of another
directory, a symbolic link, `..`, a hard link or a rename. It can fork, as on Linux, because each
child of a forked VM needs a server, but it cannot start another program. The rule contains the path that the
directory has at the start of the server, so the server loses its access if the directory is moved.
A process has at most one profile. The process that starts the file servers of directories which are
added later is therefore not confined, because its servers could not install their profiles.

**Container images.** The process that converts an image can use only files that are open already.
The process that downloads one can also open TCP connections, and connect to the socket of
`mDNSResponder`, which resolves the names of hosts.

**Traces.** The process that exports trace spans can only connect to the port or the Unix socket of
its collector.

**Flags of open directories.** In a VM with hotplug, the flag `O_APPEND` of a passed directory shows
that the guest may write to it. The profile of such a VM denies the change of the flags of open
files.

| | Linux | macOS |
|---|---|---|
| Unit | thread | process |
| System calls | only those on a list | all, but the kernel denies operations on files, sockets, processes and services |
| Sockets of the host | any path, if a thread has the permission | only the configured paths |
| Removal of files | any file in the directories of the VM's own files | only the VM's own files |
| Violation | the kernel kills the process | the call fails with `EPERM` |

The first two rows are the reason why a compromised VM process has a larger attack surface on
macOS: it can use most system calls of the kernel, although not to reach other files or processes.

The installation takes 4.1 ms (median of 15 processes, Apple M4, macOS 26.5.1), because macOS
compiles the profile each time.

Apple marks `sandbox_init` as deprecated, and does not document the format of the profiles. The
replacement, the App Sandbox, requires an application bundle, and cannot be installed after the
files are open. If a future version of macOS rejects the profile, no VM starts.

## How it fails

- **A thread needs a system call that the rules omit,** because of a bug in the rules. The kernel
  kills the VM process. `journalctl -k | grep type=1326` shows the number of the system call and the
  name of the thread.
- **The host lacks Landlock,** or supports only an older version. The VM runs with the seccomp
  filter and the supported part of the rules. `kiln doctor` reports this. Without Landlock, the log
  of each VM also contains a warning.
- **The host rejects the filter or the profile.** The VM is not created. macOS also rejects the
  profile if another program has started Kiln in a sandbox.

## Compared with Firecracker and Cloud Hypervisor

This table describes the default filters of Firecracker 1.19.0 and Cloud Hypervisor 55.0 on x86-64.

| | Kiln | Firecracker | Cloud Hypervisor |
|---|---|---|---|
| Filter for each kind of thread | yes | yes | yes |
| System calls of a vCPU thread | 31 | 29 | 45 |
| vCPU thread may open files | no | `open` | `open`, `openat` |
| System calls of the main or API thread | 52; 68 with hotplug; 86 if the VM can fork | 60 | 106 |
| That thread may open files | no | yes | yes |
| Device threads may create an `io_uring` | no | yes | no |
| Landlock | always | no | optional; paths are configured by the user |
| Violation | the kernel kills the process | `SIGSYS` handler, then exit | `SIGSYS` handler, then exit |
| Option to disable the filters | no | `--no-seccomp` | `--seccomp false` |

**Why the others allow more.** Firecracker and Cloud Hypervisor open files in the VMM process, for
example when a client adds a disk to a running VM. A client of Kiln opens such a file itself and
passes the descriptor over the API socket. The numbers for system calls count names, and do not
reflect the conditions on arguments that all three use.

## Code map

| File | Contents |
|---|---|
| `lib.rs` | `ThreadKind`, and the selection of the system |
| `environment.rs` | the environment variables that the processes of a VM keep |
| `linux.rs` | `Confinement` with all mechanisms of Linux |
| `macos.rs` | `Confinement` of macOS, for a whole process |
| `macos/profile.rs` | the text of the sandbox profile |
| `macos/sandbox.rs` | the installation of the profile |
| `linux/system_calls.rs` | the seccomp rules of each kind of thread |
| `linux/system_calls/allowed.rs` | the system calls that each kind of thread may use with any arguments |
| `linux/system_calls/program.rs` | the filter program for a set of rules |
| `linux/system_calls/requests.rs` | the permitted `ioctl` requests of each kind of thread |
| `linux/system_calls/requests/` | the requests of KVM that differ between x86-64 and aarch64 |
| `linux/paths.rs` | the Landlock rules |
| `linux/capabilities.rs` | the capabilities that each kind of thread keeps |
| `linux/trapped_calls.rs` | system calls that another process answers |

The threads apply the rules where they start: `kiln-vmm` for vCPUs, loader and pager,
`kiln-event-loop` for workers, `kiln-command-line` for the control thread and the gateway,
`kiln-file-server`, `kiln-trace-exporter` and `kiln-image-store`.

**To change a rule,** add the system call to the list of one kind of thread, with a condition on its
arguments where possible. The doc comment of each list states what the thread needs the calls for.

## Tests

```bash
cargo test -p kiln-confinement    # on Linux, for the musl target, or on macOS
```

- `tests/violations.rs` runs each forbidden action in a separate process, for each kind of thread of
  a VM, and expects `SIGSYS`.
- `tests/confined_vm.rs` creates, saves and runs a VM on aarch64 in confined threads.
- `src/linux/system_calls/program/tests.rs` executes the filter programs in an interpreter, and
  compares their decisions with the rules.
- `src/linux/paths/tests.rs` tests the Landlock rules without a filter.
- `tests/confined_process.rs` runs on macOS. A thread that exists before the confinement attempts to
  read, change and remove files, start a program, use the network, connect to sockets and signal
  another process. The same attempts succeed without the confinement.
- `tests/profile_probes.rs` tries to reach services, devices and other processes under each profile
  of macOS, and without one.
- `tests/file_servers_on_macos.rs` confines a process to a directory. The process attempts to reach
  a file next to it with paths, `..`, links, renames and a descriptor of the parent directory.
- `tests/network_and_images_on_macos.rs` attempts to open files, start programs and use the network in the
  processes for container images. The process for downloads connects to a server and resolves a
  name.
- All tests with guests run confined. After each run on the lab host, the kernel log shows whether
  any thread violated its rules.
- `crates/kiln/tests/background/narrow_filters.rs` runs each API operation on VMs without forks and
  hotplug, whose control thread has the shortest list. Each VM has one kind of device. A new
  operation or spec field must be added to the tables of this test.

## Design decisions

- [0020](../../docs/decisions/0020-system-calls-of-each-thread.md): a filter for each kind of thread
- [0037](../../docs/decisions/0037-what-threads-may-do-with-paths.md): Landlock
- [0059](../../docs/decisions/0059-only-forkable-vms-may-fork.md): the rules of a VM that can fork
- [0135](../../docs/decisions/0135-pci-hotplug.md): the rules of a VM with hotplug
- [0212](../../docs/decisions/0212-signals-from-timers.md): no signals to other processes
- [0214](../../docs/decisions/0214-rings-from-another-process.md): rings from another process
- [0218](../../docs/decisions/0218-loader-placement-after-a-restore.md): a loader that changes its
  own CPUs
- [0237](../../docs/decisions/0237-hotplug-of-shared-directories.md): a starter for file servers
- [0261](../../docs/decisions/0261-hypervisor-independent-core.md): the sandbox profile of macOS
- [0277](../../docs/decisions/0277-environment-of-vm-processes.md): environment variables
- [0171](../../docs/decisions/0171-binary-search-in-seccomp-filters.md): binary search in the
  filters
