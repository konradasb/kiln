# 0228: Hotplug of disks with a disk server

**Context.** A disk with a [disk server](0158-disk-server-protocol.md) could not be added to a
running VM, for two reasons:

- **The handshake.** The thread that adds a disk also serves all clients of the VM. It must not wait
  for a server, which can take a minute or never answer.
- **The permission to connect.** The process of a VM with `lifecycle.hotplug` may not connect to
  Unix sockets of the host. A filter cannot check the path of a socket, so the permission would
  cover every socket that the user of the process can access, such as that of a container engine.
  The thread of the disk needs new connections after a restart of the server. It inherits the filter
  of the control thread, and cannot get further permissions.

**Choice.** The client establishes the first connection, and the
[ring server](0214-rings-from-another-process.md) all later ones.

1. The client connects to the server, sends `hello`, and waits up to `timeout_ms` until an answer
   has arrived. It leaves the answer in the socket.
2. The request `AddDisk` contains the connection as `image`, and the open directory of the socket as
   `server_directory`.
3. The VM process reads the answer, with the same checks as for a disk that is present from the
   start. If the answer has not arrived, or the socket is blocking, the request fails immediately.
4. After a break, the thread of the disk sends the directory and the name of the socket to the ring
   server. The ring server opens the socket with `O_PATH | O_NOFOLLOW`, connects to
   `/proc/self/fd/N` of this descriptor, and returns the connection.

- **The VM process needs no additional system call.** The filter of the ring server also allows
  `openat` with exactly these flags, `fstat`, `connect`, `socket` for Unix sockets, and `sendmsg`
  for the connection. The ring server has no guest memory, and accepts only messages of a fixed
  size.
- **A compromised VM process reaches only the directories that a client has passed.** It cannot open
  others. The ring server refuses a name with a slash, and connects only to sockets of the type
  `SOCK_SEQPACKET`. It fails with `ELOOP` if the name is that of a symbolic link. The descriptor
  stays that of the same socket if the name changes before the connection.
- **The directory outlives the socket.** A restarted server creates a new socket with the same name.
  The path does not have to exist in the [jail](../jail.md) of the VM process, but its user needs
  access to the socket. A ring server of root keeps `CAP_DAC_OVERRIDE` for this, like the other
  threads that connect to sockets.
- **A forked VM** inherits the directory, and connects through the same ring server. A restored VM
  connects by the path in its spec, before its confinement.
- **The ring server also runs on a host that forbids `io_uring`,** because the connections depend on
  it.

The commands and the SDKs do this themselves. `kiln relay --pass served=DISK` does it for a client
that cannot pass files. A client that sends only the path gets an error that names
`server_directory`.

**Limits.**

- *The path of the socket in the spec must be valid for a restart and a restore.* Kiln does not
  compare it with the passed directory, as for the files of any other new disk.
- *The name must be that of the socket itself.* The client can follow a symbolic link for the first
  connection, but the ring server cannot distinguish it from a link of an attacker.
- *New connections require `/proc`,* which `kiln jail` mounts. Without it, a break of the connection
  lasts until the disk is removed.
- *The first connection comes from the process of the client.* A server that identifies VMs by the
  process ID of the peer sees the client, and later the ring server.

**Rejected.**

- *A handshake in the VM process without blocking.* The API would have to defer responses, and every
  VM with hotplug would need the permission to connect to all sockets of its user.
- *A thread with this permission from before the confinement.* All threads share the memory of the
  process, so a compromised one could use it. The permission would be the same as in the previous
  alternative.
- *A check of each `connect` by the ring server,* with `SECCOMP_RET_USER_NOTIF` as for
  `io_uring_setup`. The path is in the memory of the VM process, which can change it after the
  check.
- *A change of the working directory to that of the socket,* and a connection to the name. Linux
  follows links in the path of a socket, and a check of the name before the connection leaves time
  for a replacement.
- *Only the first connection.* A restart of the server would then break every added disk.
