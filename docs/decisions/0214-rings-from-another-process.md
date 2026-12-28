# 0214: io_uring instances from another process

**Context.** Requests in an `io_uring` bypass the seccomp filter. Kiln therefore creates the ring of
a disk before the confinement, and restricts it to the files of the disk. A VM with
`lifecycle.forkable` or `lifecycle.hotplug` also needs rings later, for the disks of its children
and for new disks ([0059](0059-only-forkable-vms-may-fork.md), [0135](0135-pci-hotplug.md)). Its
control thread was allowed to call `io_uring_setup` and `io_uring_register`. A filter cannot check
the restrictions of a ring, because it sees only the arguments of a system call. A compromised VM
process could therefore create a ring without restrictions, and with it:

- send and receive UDP packets, for which Landlock has no rules;
- open files, on a host without Landlock.

**Choice.** A separate process creates these rings, the *ring server*. It is forked from the VM
process before the guest memory exists, and has a filter of its own.

1. The control thread sends the files of a disk to the server over a Unix socket.
2. It calls `io_uring_setup`. Its filter does not execute the call, but passes it to the server
   (`SECCOMP_RET_USER_NOTIF`).
3. The server creates a ring, restricts it to these files, and gives it to the control thread as the
   result of the call (`SECCOMP_IOCTL_NOTIF_ADDFD`, since Linux 5.9).

The server can notice the call before the message, because `poll` checks the socket and the listener
one after the other. It therefore receives all pending messages after each call. Kiln 1.0.1 lacked
this step, and refused a few calls with `EINVAL`: 299 of 851,000 with 8 stress tests on 3 CPUs of an
Intel Pentium J5040. With this step, all 854,000 calls succeeded.

A signal can interrupt the call after the server has received it, also a signal of the kernel to a
thread that has used a ring. The kernel restarts the call, and the server receives it again, without
a request. Two measures prevent an error:

- With the flag `SECCOMP_FILTER_FLAG_WAIT_KILLABLE_RECV` (since Linux 5.19), only fatal signals
  interrupt a received call. In a test on Linux 6.12 with a signal every 20 µs, the creation of 500
  rings failed in all 102 runs without the flag, and in at most 1 of 800 runs with it.
- The control thread repeats a refused request up to 4 times. If the signal arrives between the
  transfer of the ring and the result of the call, the VM keeps an unused ring open.

Further properties:

- **No filter of a VM process allows `io_uring_setup` or `io_uring_register`.**
- **One server serves a family of forks.** Children inherit the filter. Before a fork, the parent
  connects the child to the server with a new socket. The server ends when all VMs have closed their
  connections.
- **A forked VM cannot use up the open files of the server.** Each connection is an open file, and so
  is each file of a pending request. A child of the first VM shares a limit with its own
  descendants: as many files as remain for all other VMs. Only the first VM can use all files that
  remain. A fixed limit would have to allow thousands of children for each VM, so two or three VMs
  could still use up everything.
- **A random token connects a call with its request.** It is in the message, and is the first
  argument of the call.
- **Only VMs that are forkable or have hotplug have a server.** The rings of the first disks still
  come from the VM process itself, before the confinement.
- **If the process already has a filter with a listener,** for example that of a container, Linux
  does not allow a second one. New disks then use synchronous system calls
  ([0128](0128-disk-io-without-io_uring.md)).
- **Kiln maps the memory of a ring itself.** The `io-uring` crate can use a ring from another
  process, but cannot exclude its memory from forks. A child would keep the ring of its parent and
  the files of its disk open.
- **Since [0228](0228-hotplug-of-served-disks.md),** the server also connects to the disk servers of
  new disks. It therefore runs on hosts without `io_uring` too.

A pair of Unix sockets must now be of type `SOCK_STREAM`. A datagram socket could also send messages
to other sockets of the host.

**Measured** on an Intel Pentium J5040 server (Linux 6.12) against Kiln 1.0.0, with interleaved
series, as medians with 95% intervals:

| Metric | Runs | 1.0.0 | With the ring server |
|---|---:|---:|---:|
| Fork: API request to child running, guest with 512 MiB | 30 | 4.48 ms (4.41 to 4.56) | 4.58 ms (4.53 to 4.64) |
| Disk: 4 KiB random reads, queue depth 32 | 6 | 145k IOPS (141k to 150k) | 146k IOPS (142k to 148k) |
| Disk: 4 KiB random writes, queue depth 32 | 6 | 142k IOPS (138k to 147k) | 143k IOPS (139k to 144k) |

All intervals overlap. The server of a VM with 256 MiB of memory had 0.25 MiB of private modified
memory and 0.07 MiB of page tables.

**Rejected.**

- *Sending the ring over the socket.* Linux refuses this with `EINVAL`, tested on Linux 6.12.
- *`pidfd_getfd`.* The kernel checks the permission to trace the server, which Landlock denies to a
  confined thread.
- *A supply of rings from before the confinement.* The number of children and of new disks is not
  limited.
- *Synchronous system calls for the disks of children and for new disks.* Random reads of data
  outside the page cache are 13 times slower at queue depth 32
  ([0128](0128-disk-io-without-io_uring.md)).
