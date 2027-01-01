# kiln-unix-socket

Unix domain sockets with file descriptor passing.

**Used by** `kiln-api`, `kiln-vsock`, `kiln-sdk`, `kiln-command-line`, `kiln-file-server`,
`kiln-message-socket`, `kiln-content-server`, `kiln-bench`, `kiln-block`, `kiln-fork`,
`kiln-shared-directory` and `kiln-vhost-user` · **Linux and macOS** · **No `unsafe`**

## The problem

Programs control a Kiln VM through a *Unix domain socket*: a socket with a path in the file system
instead of a network address. Two properties are easy to get wrong:

- **Access.** Whoever can connect to the API can start programs as the user of the VM. With the
  usual steps, there is a short time in which the socket exists with the wrong permissions.
- **Reliability.** The path remains when a process is killed, and then blocks the next start. A
  program that simply deletes it can delete the socket of a running VM.

The crate also passes open files over a socket. A VMM in a sandbox cannot open files, but can
receive them.

## How it works

**Creating a socket.** `listen` finishes the socket under a temporary name, and then gives it its
real name in one step:

```mermaid
flowchart LR
    bind["create under a temporary name,<br>with access for the owner only"] --> listen["accept<br>connections"]
    listen --> rename["rename to the<br>real name"]
```

When the path appears, the socket has the correct permissions and accepts connections. A client can
therefore wait for the path, and then connect without a retry. The rename uses the flag
`RENAME_NOREPLACE` and fails if the path exists, so nothing is overwritten. On a file system without
this flag, such as NFS, a hard link and the removal of the temporary name replace the rename.

`listen_for_packets` does the same for a socket of the type `SOCK_SEQPACKET`, which preserves the
boundaries of messages. Memory servers and disk servers use it. It requires Linux.

**Replacing an abandoned socket.** If the path already exists, `listen` tries to connect to it:

| Result | Action |
|---|---|
| connection refused | the process is gone, and the socket is replaced |
| connected, or no response | a process uses the socket. `listen` tries again for up to 500 ms, because the kernel closes the files of a killed process with a delay, and then returns an error |
| not a socket | the file is kept, and `listen` returns an error |

macOS also refuses a connection if the accept queue of a running process is full. `listen` therefore
tries to connect a datagram socket there. The kernel refuses it with another error if a process has
the socket open. `connect_now`, with which clients find out whether a VM still has a process, repeats
a refused connection in the same way.

Two processes can find the same abandoned socket at the same time. Each first renames the file,
which succeeds for only one of them, and checks the renamed file again. A new socket is therefore
never removed by mistake.

**The user behind a path.** A client can have more rights than the process that it talks to, such as
root for a VM of an unprivileged user. `SocketOwner` checks that the client reaches the expected
user:

- Before the connection, it follows the path one component at a time, and refuses a symbolic link
  that another user than root and the current one controls. It then reads the owner of the socket.
- After the connection, it compares this owner with the user of the process (`SO_PEERCRED`,
  `LOCAL_PEERCRED`). A socket of root or the current user needs no comparison.

**Passing files.** A message on a Unix domain socket can carry open files (`SCM_RIGHTS`). The kernel
gives the receiver its own descriptors for them. The receiver does not need permission to open the
files. Linux limits a message to 253 files.

## How it fails

- **Another process uses the socket:** `ListenError::InUse`, with the path.
- **Another error,** for example a missing directory: `ListenError::Refused`, with the path and the
  cause.
- **The path or the process belongs to an unexpected user:** an error of the kind
  `PermissionDenied`, with both users or with the name of the link.
- **A message has too many files, or a packet is too long:** an error. The received files are
  closed.

## Compared with Firecracker and Cloud Hypervisor

| | Kiln | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---|---|---|
| Access to the API socket | owner only | by the umask of the caller | owner only |
| Abandoned API socket | replaced | error, the user removes it | replaced, protected by a lock file |
| Files over the API | all devices with a path | no | network and VFIO devices |

## Code map

| File | Contents |
|---|---|
| `lib.rs` | `listen`, `listen_for_packets`, `connect_now`, `is_temporary`, `UnboundSocket` for a socket that is created in advance, and `SocketPath`, which removes the path on drop |
| `passed_files.rs` | sending and receiving open files |
| `blocking_reader.rs` | `BlockingReader`: blocking reads that notice the end of a connection on macOS |
| `messages.rs` | `receive_message`: messages of a fixed size with files, for the servers that all VMs of a family share |
| `own_descriptors.rs` | access to inherited file descriptors by number |
| `guest_descriptors.rs` | the file descriptors that a guest can occupy |
| `peer.rs` | whether the program at the other end has finished or closed the connection, and its process ID; the end of a connection in both directions |
| `socket_owner.rs` | `SocketOwner`: the user that the process at a path must have |
| `linux.rs`, `macos.rs` | the system calls that differ between the two systems |

## Tests

```bash
cargo test -p kiln-unix-socket
```

The tests use real sockets. One test lets two threads replace the same abandoned socket at the same
time, 200 times.

## Design decisions

- [0016](../../docs/decisions/0016-vsock-on-unix-sockets.md): vsock connections over a Unix domain
  socket
- [0093](../../docs/decisions/0093-file-descriptors-in-place-of-paths.md): open files in place of
  paths
- [0275](../../docs/decisions/0275-commands-for-vms-at-an-api-socket.md): the path of an API socket in
  place of a name
