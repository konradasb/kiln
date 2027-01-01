# 0293: End of the file servers

**Context.** Each shared directory has a file server in a process of its own
([0099](0099-shared-host-directories.md)). It ended only when its socket was closed. As for the
other helper processes ([0289](0289-end-of-helper-processes.md)), this depends on how a VM uses its
open files: a message to a file server can contain any of them, and so can the socket of a child.

A file server handles each request of the guest, so a second file to wait for must not cost a
system call per request.

**Choice.** A file server also ends with the VMs, which a pidfd reports.

- **For a VM that cannot be forked, the pidfd is that of the VM process.** The process opens it
  before the guest runs. The starter of file servers now uses it too.
- **For a forkable VM, the pidfd is that of the ring server**, which ends after all VMs of the
  family. The copies that a file server makes of itself for children inherit the pidfd.
- **The sockets have a timeout of 1 s.** A request that arrives earlier needs the same system calls
  as before. After the timeout, the server waits with `ppoll` for the socket and the pidfd, without
  another timeout. An idle server therefore does not wake up periodically.
- **The timeout also applies to replies.** A server that waits for room in a socket ends too.
- **Data in the socket comes first.** A server still handles the last requests of a VM.

The filters of file servers permit `setsockopt` for the two timeouts only. The filters of a VM
process do not permit it at all, so a VM cannot remove the timeouts.

**Rejected.**

- **`ppoll` before each request.** It is one more system call for each request.
- **A second thread.** A process with several threads cannot fork safely, and a file server forks
  for each child of its VM.
- **`PR_SET_PDEATHSIG`.** The signal comes at the end of the *thread* that has forked the server.
  A program with several threads can end that thread early.
- **A periodic signal.** It interrupts system calls, and `fallocate` on a tmpfs then fails with
  `EINTR`.

**Limits.**

- If the ring server of a forkable VM fails, the file servers end once they are idle.
- A forkable VM in a container that already has a seccomp filter with a listener relies on the
  connections, like its ring server.
- On macOS, a forked process does not inherit a kqueue, so the servers rely on the connections.
- The timeout costs a timer in the kernel for each wait of the server. A message of 64 bytes and its
  reply take 17.1 µs and 17.7 µs with it, and 17.0 µs and 17.5 µs without it (two series, medians of
  7 runs with 200,000 messages between two threads, Intel Pentium J5040, with other load on the
  host).
