# 0237: Hotplug of shared directories

**Context.** Clients can add disks, network cards and PCI devices of the host to a running VM with
`lifecycle.hotplug` ([0135](0135-pci-hotplug.md)), but no shared directories. The process of the VM
starts the [file server](0099-shared-host-directories.md) of a directory with `fork`, before the
guest memory exists and before its confinement. Afterwards, it can neither fork a server nor open
the directory. The server also must not get access to anything but the directory, and VMs without
hotplug must not pay for the feature.

**Choice.** A second process, the *starter*, forks the file servers of a VM with
`lifecycle.hotplug`. The client opens the directory.

1. The VM process forks the starter at its own start, like the
   [ring server](0214-rings-from-another-process.md). The starter confines itself and waits.
2. The client opens the directory, and sends it with the request `AddShare`.
3. The VM process creates a socket pair, and sends one end and the directory to the starter.
4. The starter forks a file server, which confines itself to the directory as at the start of a VM.
5. The VM process waits up to 5 s until the server is ready, and connects the device to a PCI slot.

From then on, the directory does not differ from one in the original spec. Snapshots, restores,
forks and `kiln start` need no other code. A forked VM gets a connection of its own to the starter
of its parent. The starter exits with the last VM that uses it.

- **The VM process needs no additional system call,** and other VMs have no additional process.
- **The starter has no guest memory.** Its filter allows the system calls of a file server, the 11
  that confine one, and `pidfd_open` to notice its exit. It has no Landlock rules, because its
  file servers would inherit them. A file server could then not move files between directories,
  whatever its own rules allow. A starter of root keeps `CAP_SYS_CHROOT` in addition to the
  capabilities of a file server.
- **The client decides on the access of the guest, and not the VM process.** A guest may have taken
  over the VM process. If the guest may write, the client opens the directory with `O_APPEND`,
  which has no effect on a directory. The filter of the VM process does not allow `F_SETFL`, so
  the process cannot add the flag. The starter compares it with the request.
- **The starter refuses a directory that is open with `O_PATH`.** The VM process has such
  directories for the [connections to disk servers](0228-hotplug-of-served-disks.md).
- **A forked VM cannot use up the starter.** Each connection is an open file of the starter, and so
  is a *pidfd* for each file server that runs. The starter divides them like the open files of the
  ring server ([0214](0214-rings-from-another-process.md)): a child of the first VM, with all of its
  descendants, can have as many as remain for the other VMs. The starter allows 16,120 in total, or
  fewer if the hard limit of open files is lower than 16,384. Further connections and file servers
  are refused, and the other VMs can still add directories. Only the first VM can use all files that
  remain.
- **The tag of an added directory is unique among the IDs of all removable devices.** `kiln device
  rm` and the clients then need no kind of device. In a spec, a tag can still be the same as an ID.
  The command then removes the device with the ID first.

**Limits.**

- *A compromised VM process can have any directory served read-only that a client has passed to it
  open for reading.* The documentation of the API therefore asks for `O_PATH` for
  `server_directory`.
- *Kiln does not limit the forks of a file server.* A file server forks for each child of its VM,
  and does not know the other file servers of the family. A compromised VM process can therefore
  still create any number of processes. `pids.max` of a [jail](../jail.md) limits the processes of
  the whole family, but does not divide them among its VMs.
- *A directory cannot be added over a network,* because the client passes an open file.

**No hotplug of the vsock device.** Cloud Hypervisor has it, but it is not simple in Kiln. The
confined process can neither create the socket for connections to the guest, nor connect to the
sockets of `host_ports`. A filter cannot check the path of a socket, so that permission would cover
all sockets of the user. A VM has at most one vsock device, and the device needs no process of its
own. Declare it in the spec instead. Without `socket` and `host_ports`, programs on the host connect
to the guest [over the API](0118-vsock-over-the-api.md).

**Rejected.**

- *The client starts the file server, and passes its socket.* Cloud Hypervisor does this with
  `virtiofsd`. Every client would need the program of the server in a matching version, and the
  server would run with the privileges of the client, outside the jail of the VM. A snapshot, a
  restore and a fork would also need the client.
- *One idle file server for each directory that may be added.* The spec would have to contain their
  number, and each would be a process for a directory that may never come.
- *The ring server starts the file servers.* Its filter would then have to allow access to files.
  Every forkable VM has a ring server, also without hotplug.
- *A wider filter for the VM process.* A guest that takes over the process could then open files.
- *The client connects to the starter itself.* The starter would need a socket with a path in the
  runtime directory, and the VM process would still have to create the device in a second request.
- *Read and write access as a field of the request alone.* A compromised VM process could then
  write to a directory that was shared read-only.
