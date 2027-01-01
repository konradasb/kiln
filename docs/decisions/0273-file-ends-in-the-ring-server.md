# 0273: End of files in the ring server

**Context.** One ring server prepares the disks of a VM and of all its forks
([0214](0214-rings-from-another-process.md)). It has a single thread. It receives the files of each
disk, and closes its copies after it has created the ring.

`close` calls the file system even if other processes still have the file open. NFS then writes back
the data of the file, and FUSE waits for an answer of its server. If this storage does not respond,
the ring server waits too. The control threads of all other VMs of the family then wait in
`io_uring_setup` as soon as they create a disk, including VMs with disks on other storage.

**Choice.** The ring server closes these files through an `io_uring` of its own
(`IORING_OP_CLOSE`).

- **The kernel waits in a thread of its own.** It uses one only for files whose file system has work
  to do at the end of a file. It closes files of ext4 and XFS immediately.
- **The ring can only close files.** It is created before the confinement, and restricted like the
  rings of the disks. The filter of the ring server now also permits `io_uring_enter`.
- **A file counts for the VM that has sent it until it is closed.** A VM can therefore not use up the
  files of the server with storage that does not respond.
- **A ring server without this ring closes the files itself.** This applies to hosts that forbid
  `io_uring`. Their VMs do not send files of disks to the server.

**Rejected.**

- **A thread for the end of files.** The ring server is the fork of a process that may have several
  threads. Another thread can hold the lock of the standard library for new threads at the moment of
  the fork, and the start of a thread in the child would then wait forever.
- **A ring server for each VM.** Each one is a process, and a confined VM cannot start one for its
  child.

**Limits.**

- The kernel closes at most 64 files at the same time, and fewer on a host with less than 16 CPUs.
  Further ones wait, including those of other VMs, and count for their VMs in the meantime.
- The connection to a disk server or to a vhost-user back end still looks up the name of a socket in
  a directory of the host. If this directory is on storage that does not respond, the server waits.
