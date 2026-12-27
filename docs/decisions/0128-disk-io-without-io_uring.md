# 0128: Disk I/O without io_uring

**Context.** Some hosts forbid `io_uring`: by the setting `kernel.io_uring_disabled`, or by the
seccomp profile of a container. Until now, Kiln did not create a VM with a disk on such a host.
Firecracker 1.19.0 uses synchronous system calls by default, in the thread that serves all devices.
Cloud Hypervisor 55.0 falls back to Linux AIO, and then to synchronous system calls.

**Choice.** If the host forbids `io_uring`, disks use synchronous system calls.

- **Each queue of a disk has a worker of its own.** A request blocks its thread until the storage
  answers. The other devices of the VM, and the other queues of the disk, use other threads. These
  workers do not count towards `io.workers`, and have the same seccomp filter as other workers.
- **The path is the one for files on a tmpfs** (decision 0123), extended by durable writes,
  `fallocate` and the pages of an overlay's map. No other part of the device changes, so overlays,
  snapshots, forks and several queues work as before.
- **Kiln decides once for each VM,** when it creates the disks. The test is a request for a ring
  without entries, which the kernel refuses either way, with a different error. A disk keeps its
  method when a fork replaces its overlay.
- **There is no option.** `kiln doctor` reports a host without `io_uring` as limited, and says how
  to permit it.

**Rejected.**

- *Synchronous calls in the shared worker, like Firecracker.* A slow disk or a flush would stop the
  network of the guest.
- *Linux AIO.* It is asynchronous only for direct I/O, and Kiln uses the page cache.
- *A pool of threads for each queue.* It would execute several requests at once, as `io_uring` does.
  Several queues have the same effect without a second mechanism.
- *Synchronous calls on all hosts.* The last table shows the loss for data outside the page cache.

**Evidence.** `fio` with direct I/O in a guest with one vCPU, on the lab host (Intel Pentium J5040,
Linux 6.12, 3 CPUs for the VM). The image has 512 MiB. The values are medians of 3 boots. The host
forbids `io_uring_setup` with a seccomp filter of systemd in the column "synchronous".

Data in the page cache:

| Guest I/O | tmpfs, `io_uring` permitted | tmpfs, synchronous | ext4, `io_uring` | ext4, synchronous |
|---|---:|---:|---:|---:|
| 4k random read, QD1, IOPS | 49,125 | 49,124 | 45,125 | 48,864 |
| 4k random write, QD1, IOPS | 47,586 | 47,685 | 31,023 | 45,395 |
| 4k random read, QD32, IOPS | 147,406 | 147,038 | 147,769 | 146,802 |
| 4k random write, QD32, IOPS | 142,196 | 143,436 | 130,966 | 143,291 |
| 1M sequential read, MiB/s | 4,585 | 3,497 | 3,455 | 3,651 |
| 1M sequential write, MiB/s | 2,584 | 2,443 | 2,874 | 2,413 |

Random reads of data on ext4 that is not in the page cache at the start:

| Guest I/O | `io_uring` | synchronous |
|---|---:|---:|
| 4k, QD1, IOPS | 6,258 | 6,737 |
| 4k, QD32, IOPS | 108,877 | 8,569 |
| 4k, QD32, 2 vCPUs and 2 queues, IOPS | 129,723 | 17,801 |

- Data in the page cache is as fast as with `io_uring`, except for large reads from a tmpfs. The
  worker shares these with a kernel thread if it has a ring (decision 0125).
- Small writes to ext4 at queue depth 1 are 46 % faster than with `io_uring`, which passes each of
  them to a kernel thread. Decision 0130 uses this on hosts that permit `io_uring`.
- One of the three runs of 1 MiB writes to ext4 reached only 665 MiB/s.

**Costs.**

- A queue waits for one request to the storage at a time. Data outside the page cache is 13 times
  slower at queue depth 32.
- Each queue of a disk needs a thread.
- A pause of the VM waits for the current request, such as a flush.
