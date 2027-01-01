# kiln-file-server

FUSE server for host directories, in a confined process: executes the file operations of a guest
that has mounted a shared directory.

**Used by** `kiln-shared-directory` (the virtio-fs device) and `kiln-vmm` · **Uses** `kiln-fork`,
`kiln-confinement`, `kiln-unix-socket` · **Works on** Linux, and with other means on
[macOS](#macos) · **`unsafe` only for the fork** (`process.rs`) **and for system calls of macOS**
(`macos/system_calls.rs`)

## The problem

Developers and agents want to work on a host directory from within a VM. The guest is untrusted, so
two questions decide the design:

- **Who opens the files?** A process that the guest might take over must not be able to open
  anything else.
- **Who copies the data?** The usual server, `virtiofsd`, reads and writes guest memory directly.
  That requires guest memory that several processes share. In Kiln, shared memory makes a boot 56 ms
  slower ([decision 0028](../../docs/decisions/0028-private-guest-memory.md)), and excludes live
  forks and lazy restores.

This server runs in a process of its own and never sees guest memory. It receives requests over a
socket, and passes the files that the guest has opened to the VM process. The device there transfers
their content without the server. On an Intel Pentium J5040, a guest reads random 4 KiB blocks at
queue depth 32 with 147,718 IOPS this way, against 82,315 IOPS with Cloud Hypervisor 55.0 and
`virtiofsd` 1.15.0 (a 512 MiB file on a tmpfs, 1 vCPU, median of 30 runs;
[results](../../docs/benchmarks/pentium-j5040.md#shared-directories)). [Decision
0148](../../docs/decisions/0148-direct-access-to-shared-files.md) explains the design.

## Background: FUSE and virtio-fs

1. **A Linux file system can be a program.** FUSE (*file system in user space*) turns each file
   operation into a message: `FUSE_LOOKUP` finds a name, `FUSE_OPEN` returns a handle, `FUSE_READ`
   returns bytes. Normally the program and the applications are on one machine.
2. **virtio-fs carries the same messages out of a VM.** The guest kernel puts FUSE requests on a
   virtqueue, and the host answers them. The guest needs no agent: `mount -t virtiofs` is enough.
3. **FUSE refers to files by number.** After a `FUSE_LOOKUP`, the guest uses a *node* number until
   it sends `FUSE_FORGET`. The server therefore has to remember what each number stands for, for as
   long as the guest wants. That is the state that a snapshot or a fork must preserve.

## How it works

```mermaid
flowchart LR
    subgraph guest
        A[application] --> K[guest kernel<br>FUSE client]
    end
    subgraph vmm [VM process]
        D[kiln-shared-directory<br>copies requests and replies,<br>transfers content]
    end
    subgraph server [file server process]
        S[one thread<br>nodes and handles]
    end
    K -- virtqueue --> D
    D -- Unix socket --> S
    S -. open files .-> D
    S -- openat, mkdirat, fsync --> F[(shared directory)]
    D -- preadv, pwritev --> F
```

`Connection::start_server` forks the VM process. The child:

1. gives up the terminal, the session and every inherited descriptor except the directory and the
   socket;
2. makes the directory its root with `chroot`, if it is permitted to. If it is not, and the host has
   no Landlock, the start fails before the fork;
3. keeps at most the capabilities `CAP_CHOWN`, `CAP_DAC_OVERRIDE` and `CAP_FOWNER`;
4. applies Landlock rules that allow only this directory, and a system call filter;
5. handles requests until the socket is closed or the VM has [ended](#end-of-the-processes), and
   exits.

A fork is used instead of a separate program because a jail contains no programs. The child
allocates memory and writes to the log. In a program with several threads, the start therefore fails
until the program has called `kiln_fork::allow_forks_with_threads`
([0232](../../docs/decisions/0232-forks-of-a-program-with-threads.md)).

### Messages

A *frame* is a 12-byte header and a payload. There are five kinds:

| Frame | Payload | Reply |
|---|---|---|
| `Request` | a FUSE request, and the room that the guest has for the reply | the FUSE reply, or nothing for requests such as `FUSE_FORGET` |
| `RequestWithFile` | like `Request`, for a read or write of an open file | like `Request`. The descriptor of the file may be attached |
| `Restore` | the state of a saved server, or nothing for a new guest | 0 or an error number. Also shows that the server is ready |
| `Save` | a socket for the reply, as a file descriptor | the state, as JSON |
| `Fork` | a socket for the reply and that of the new server | 0 or an error number |

Every frame has exactly one reply, in order. The device can thus match them without knowing FUSE.

The replies to `Save` and `Fork` arrive over their own socket. On a slow file system, the VM can
stop waiting for them. A late reply then does not mix with those to the guest, and the guest keeps
its shared directory.

### Open files

A round trip to the server takes longer than the transfer of a small block. The server therefore
attaches the descriptor of an open file to a reply, from the second transfer of the file on. A
*grant* in the header of the reply says whether the device may only read, or also write.
`FileUse::of` finds the requests that the device can handle with the file, so all knowledge of FUSE
remains in this crate.

The descriptor gives the VM process no additional access, because the server would execute the same
transfers for it. Directories are never passed, as a descriptor of a directory leads to other files.

### Nodes

The server stores each node as **a name in a parent node**, not as an open file:

- **Descriptors are a cache.** Up to 16,384 files, or half of the descriptor limit, stay open with
  `O_PATH`. The oldest are closed, and opened again by name when needed. At most half of them are
  files that the guest has removed. These have no name, so a guest with more of them gets `ESTALE`
  for the oldest. Files that the guest has open are not affected.
- **A file that is opened again is verified.** If the device or inode number differs, the guest gets
  `ESTALE`, not the content of another file.
- **A state is small and portable.** It lists names, so a guest can be restored on a copy of the
  directory.
- **A state identifies open files** by their inode number and creation time. If the host has
  replaced such a file since the snapshot, a restored guest gets `ESTALE`. In a copy of the
  directory, all files have other identities, so the server compares them only if the shared
  directory itself is the same one.
- **Without identities, the name decides.** This applies to copies, to files that were not open, and
  to file systems without creation times, such as overlayfs. The first file with the name and type
  of a restored node counts as its file.
- **Names are resolved before they change.** If the guest renames, replaces or removes a file after
  a restore, the server first identifies the restored node with this name. It also opens the files
  of all handles that lose their name, because they cannot be opened later.
- **The nodes in a snapshot have at most 64 MiB**, enough for about 680,000 files with names of 15
  bytes. With three or more directories, the limit of each is a part of 128 MiB, because the state
  of a VM has at most 256 MiB. Above the limit, the server omits closed files first, and then
  directories. A restored guest looks up the omitted files again.
- **A snapshot omits open files that have lost their name on the host.** Otherwise a restored server
  would take another file with this name for them.

### Directories for a running VM

A client can add a shared directory to a running VM with `lifecycle.hotplug`. The VM process is then
confined: it can neither open the directory nor fork a server. A second process, the *starter*, does
the latter. It is forked at the start of such a VM, and waits:

```mermaid
sequenceDiagram
    participant C as client
    participant V as VM process
    participant P as starter
    participant S as file server
    C->>V: request with the open directory
    V->>P: the directory and one end of a new socket pair
    P->>S: fork()
    S->>S: confines itself to the directory
    V->>S: Restore, without a state
    S-->>V: 0
```

The guest may have taken over the VM process, so the starter does not believe it. The client states
the access of the guest in the flags with which it opens the directory. A confined VM process cannot
change them:

| Flags | Access |
|---|---|
| `O_RDONLY` | read |
| `O_RDONLY` and `O_APPEND` | read and write |
| `O_PATH` | none |

`O_APPEND` has no other effect on a directory. The access must match the request, so a directory
that a client has shared read-only stays read-only.

The starter and its servers inherit nothing from the guest, because the starter is older than the
guest memory. The starter has no Landlock rules: a server would inherit them, and could not allow
itself more. Its [system call filter](../kiln-confinement/README.md) is that of a file server plus
the calls that confine one, and `pidfd_open`. As root, it also keeps `CAP_SYS_CHROOT`. A forked VM
shares the starter of its parent, over a connection of its own.

A forked VM cannot use up the starter for the others. Each connection is an open file, and so is a
*pidfd*, the descriptor with which the starter notices the exit of a file server. The starter
[divides these files](../kiln-fork/README.md#servers-for-a-family-of-vms) among the VMs, and thereby
also the file servers that it starts. Only the first VM can use all files that remain. The copies
that file servers make of themselves for [forks](#forks-of-a-vm) do not count.

### End of the processes

A file server ends when its connection is closed, and the starter when all connections are closed.
This is the usual case. However, the VM process can send any open file to a server, including the
other end of a connection, and then the connection stays open.

On Linux, all these processes therefore also end with a pidfd, a descriptor that reports the end of
a process. For a VM that cannot be forked, it refers to the VM process. For a forkable VM, it refers
to the [ring server](../kiln-block/README.md#the-ring-server), which ends after the last VM of the
family.

A file server must not wait for both files before each request, because this needs an additional
system call. Instead, the kernel interrupts a wait for the socket after 1 s. Only then does the
server wait for both files ([0293](../../docs/decisions/0293-end-of-file-servers.md)).

### Extended attributes

A file can have named attributes besides its content. The first part of the name says who uses them:

- `user`: programs.
- `security`: the kernel. For example, `security.capability` gives a program some of the privileges
  of root.
- `trusted`: privileged programs and the kernel, such as an overlay file system.

A guest needs all three for its own programs, but its `security.capability` must not give privileges
on the host. The server therefore stores `security` and `trusted` attributes with the prefix
`user.kiln.`, and hides the real ones of the host. It stores a guest's own `user.kiln` attributes
with a second prefix, so an unprivileged program in the guest cannot forge the capabilities of
another one.

Attributes are an option of each shared directory. With them, the guest asks for the capabilities of
each new file, and the server checks for them at each write.

### Forks of a VM

```mermaid
sequenceDiagram
    participant V as VM process
    participant S as file server
    participant C as child's file server
    V->>S: Fork, with one end of a new socket pair
    S->>C: fork(): copies the nodes and handles
    S-->>V: 0
    V->>V: forks the VM; the child has the other end
```

The server has one thread and handles one frame at a time, so the copy is always consistent. Parent
and child have the same files open and use the same directory.

Only the server of a VM with `lifecycle.forkable = true` forks itself. Any other server answers with
`EPERM`, because a VM process that cannot create processes must not do so through its servers. The
VM process chooses at the start of a server or of the starter, before the guest runs.

## macOS

The server, its messages and its nodes are the same as on Linux. The modules `linux` and `macos`
contain the system calls, under common names, and `lib.rs` selects one of them as `system`.

| | Linux | macOS |
|---|---|---|
| Barrier around the process | `chroot`, Landlock, seccomp | a [sandbox profile](../kiln-confinement/README.md#macos) |
| A file that the guest knows, but has not opened | a descriptor with `O_PATH` | the open directory, the name, and a comparison of the inode before each use |
| Error numbers, flags and names of attributes | those of FUSE | converted, because FUSE uses those of Linux |
| Position in a listing | from the file system | the number of the entry, because `readdir` has no stable position |
| `fsync` | `fsync` | `F_FULLFSYNC`, because `fsync` leaves the data in the cache of the drive |
| Space for a file | `fallocate` | `F_PREALLOCATE` after the end, and `F_PUNCHHOLE` for whole blocks |
| Maximum of open files | 16,384 references | 4,096 references, and 16,384 files in total |

- **Two names can be one node.** APFS ignores the case and the Unicode form of names. The server
  recognises this by the inode, as for hard links.
- **A socket in a message stays open in the sender** until the receiver confirms it. Otherwise, the
  kernel of macOS can disconnect the socket when another process closes one. The starter confirms
  each message with one byte.
- **References keep a directory open.** A reference to a file consists of its name and the open
  directory, which a forked server must keep even if the directory itself has no reference any more.
- **macOS keeps the set-user-ID bit** when root writes to a file, and at each allocation. The server
  removes it. As root, it also performs all writes itself, instead of passing the file to the VM.
- **The starter has no profile**, because a process can install only one, and its children inherit
  it.

## How it fails

- **The guest sends an invalid request**: it gets an error number, such as `EINVAL`. Names that
  contain `/`, and `.` and `..`, are refused. Symbolic links are never followed on the host.
- **The guest wants more than it may**: device nodes (other than the whiteouts of an overlay file
  system) are refused with `EPERM`, as is every mode with the set-user-ID or set-group-ID bit for a
  file, even if the file has the bit on the host. Changes to a read-only directory are refused with
  `EROFS`, more than 2²⁰ nodes with `ENOMEM`, and more than 2²⁰ open files with `ENFILE`. The
  descriptor limit of the host can permit fewer files.
- **The server exits**: `Connection::is_lost` is true from then on. The device answers every request
  with `EIO`, and the VM continues.
- **The starter cannot start a server**, for example at a limit of processes: it logs the reason and
  closes the socket, so the request for the directory fails. The VM continues.
- **A forked VM and its own forks have used their share of the starter**: the starter refuses
  further connections and servers. The other VMs of the family can still add directories.
- **The server does not respond**: `Save`, `Restore` and `Fork` fail after 5 s. After `Save` and
  `Fork`, the guest continues to use the directory. Its requests wait until the server has handled
  the earlier frames.
- **The server has no free descriptor** for the sockets of `Save` or `Fork`: these fail with
  `EMFILE`, and the guest continues to use the directory.
- **An open file has no name when a snapshot is taken**, because the guest or the host has removed
  or replaced it: the restored guest gets `ESTALE`.
- **The host replaces an open file between a snapshot and its first use after the restore**: the
  restored guest gets `ESTALE`. If the guest was restored on a copy of the directory, or the file
  system has no creation times, the server cannot detect this and uses the new file.
- **A FIFO or a device file in the directory** is listed, but not opened, so it cannot block the
  server.

## Compared with Firecracker and Cloud Hypervisor

| | Kiln | Firecracker 1.19 | Cloud Hypervisor 55 |
|---|---|---|---|
| Shared directories | built in | — | with an external `virtiofsd` |
| Guest memory | private | — | shared (`shared=on`) or huge pages |
| Copies between a file and the guest | page cache, guest | — | page cache, guest |
| 4 KiB random read, QD32 | 150,311 IOPS | — | 69,151 IOPS |
| 1 MiB write, QD1 | 2,295 MiB/s | — | 695 MiB/s |
| Extended attributes | optional, renamed on the host | — | optional, by `virtiofsd` |

The rates were measured on an Intel Pentium J5040 with a file on a tmpfs, 1 vCPU and two CPUs for
all threads, as medians of 5 boots. `virtiofsd` supports more of a file system, such as POSIX ACLs.

## Code map

| File | Contents |
|---|---|
| `connection.rs` | `Connection`, the VM's end: start, save, restore and fork a server |
| `process.rs` | the forks and their confinement |
| `starter.rs` | `ServerStarter`, the process that starts servers for a confined VM |
| `starter/simulation.rs` | the same without processes, for tests |
| `frame.rs` | frame and reply headers, and size limits |
| `frame_reader.rs` | `FrameReader`, which receives the requests with few system calls |
| `vm_socket.rs` | `VmSocket`, whose operations end with the VMs |
| `open_file.rs` | the interface for transfers without the server: `FileUse`, `FileGrant` and the replies |
| `linux.rs`, `linux/` | the system calls on Linux: references to files, listings, error numbers and the confinement of the process |
| `macos.rs`, `macos/` | the same on macOS, and the allocation of space |
| `directory_entries.rs` | the interface for the entries of a listing |
| `fuse.rs`, `fuse/` | the FUSE protocol of Linux: operations, requests and replies |
| `saved.rs` | `SavedFiles`, the state in a snapshot |
| `server.rs` | the loop, and the dispatch of requests |
| `server/nodes.rs`, `server/handles.rs` | the files that the guest knows, and those that it has open |
| `server/nodes/changed_names.rs` | the names of nodes after a creation, a rename or a removal |
| `server/nodes/state.rs`, `server/nodes/restored_names.rs` | the nodes in a snapshot, and the restored ones without a known inode |
| `server/nodes/identification.rs` | the files of restored nodes |
| `linux/identity.rs`, `macos/identity.rs` | the inode number and creation time that identify a file in a snapshot |
| `server/entries.rs`, `server/attributes.rs`, `server/content.rs`, `server/directories.rs` | the operations |
| `server/extended_attributes.rs`, `server/attribute_names.rs` | extended attributes, and their names on the host |
| `server/arguments.rs`, `server/names.rs`, `server/reply.rs` | parsing of requests, checks of names, and assembly of replies |

## Tests

```bash
cargo test -p kiln-file-server     # on Linux or macOS
```

- Unit tests send FUSE requests to a server in the same process, including hostile names, links and
  states.
- `tests/starter.rs` starts servers from a confined thread, and with directories that the starter
  must refuse. It also checks that all processes end with the VM. `tests/limited_files.rs` uses up the share of a VM under a low limit of open files.
- A property test changes names between restores, and compares each open file with a model.
- The fuzz target `fuzz/src/file_server.rs` sends arbitrary requests, moves the state between
  servers, and checks that no file outside the directory changes.
- The fuzz target `fuzz/src/server_starter.rs` sends arbitrary messages from a fork to the process
  that starts the servers, and checks that the other VMs still get servers.
- Tests with real guests are in `crates/kiln-vmm/tests/linux_guests/shares.rs`, and those of
  confined VM processes in `crates/kiln/tests/`. Those on macOS are in
  `crates/kiln/tests/run_on_macos/shares.rs`.

## Design decisions

- [0293](../../docs/decisions/0293-end-of-file-servers.md): the end of the file servers, and
  [0289](../../docs/decisions/0289-end-of-helper-processes.md): that of their starter
- [0237](../../docs/decisions/0237-hotplug-of-shared-directories.md): servers for directories that
  are added to a running VM
- [0265](../../docs/decisions/0265-shared-directories-on-macos.md): shared directories on macOS
- [0099](../../docs/decisions/0099-shared-host-directories.md): shared host directories without
  vhost-user
- [0148](../../docs/decisions/0148-direct-access-to-shared-files.md): open files for the device
- [0258](../../docs/decisions/0258-metadata-requests-of-shared-directories.md): fewer system calls
  and wakeups for metadata requests
- [0147](../../docs/decisions/0147-extended-attributes-in-shared-directories.md): extended
  attributes under other names
- [0058](../../docs/decisions/0058-a-forked-vm-is-a-forked-process.md): a live fork as a fork of the
  process
- [0028](../../docs/decisions/0028-private-guest-memory.md): private guest memory
- [0232](../../docs/decisions/0232-forks-of-a-program-with-threads.md): forks of a program with
  several threads
