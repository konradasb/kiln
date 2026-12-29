# 0148: Direct access to shared files

**Context.** Each request of a guest for a shared directory passed through the file server
([0099](0099-shared-host-directories.md)). A 4 KiB read therefore needed a wakeup of the server and
one of the device, and each byte was copied three times. Cloud Hypervisor with `virtiofsd` read
1 MiB blocks twice as fast, and random 4 KiB blocks at queue depth 32 almost five times as fast.

**Choice.** The server passes the open files of the guest to the device, which transfers their
content itself.

- **The device receives a file with the second transfer.** It marks each read and write of a file
  that it does not have. The server replies as usual, and attaches the descriptor (`SCM_RIGHTS`)
  from the second one on. Many small files are closed after a single transfer, and gain nothing from
  a descriptor.
- **The device then calls `preadv` and `pwritev`** between the file and guest memory. The content is
  copied once.
- **All other requests still go to the server:** lookups, attributes, `fsync`, appending writes, and
  requests with an unusual layout. The server remains the only process that opens files.
- **With extended attributes, the device only reads.** The server has to remove the capabilities of
  a program before each write ([0147](0147-extended-attributes-in-shared-directories.md)).
- **The device only reads files that are open with `O_SYNC` or `O_DSYNC`.** It splits large writes,
  and each part would sync the file.
- **The device keeps up to 64 files for each directory.** It closes a file when the guest does, and
  closes the least recently used one at the limit. If the process has no free descriptor, the server
  continues to transfer the content.
- **Each directory has its own worker thread,** because a transfer can wait for the storage of the
  host. Other devices do not wait.

Four further changes contribute:

- **Batches at high queue depths.** The device uses the polling and interrupt coalescing of the
  disks ([0123](0123-synchronous-disk-io-on-tmpfs-and-queue-polling.md),
  [0124](0124-adaptive-interrupt-coalescing-for-disks.md),
  [0146](0146-disk-batches-on-a-shared-cpu.md)). It completes requests of 64 KiB or more
  immediately.
- **`FUSE_ASYNC_DIO`.** Without this capability, Linux executes asynchronous direct I/O
  synchronously, so the queue depth was always 1.
- **Writes in pieces of 64 KiB.** If a file system supports large pages, Linux 6.12 touches all
  remaining source pages before it copies each page. The time for a write is quadratic in its size.
  Together with polling, 1 MiB writes to a tmpfs rose from 727 to 2,285 MiB/s.
- **Reads of the requested size.** After a large read, the server read the same amount for each
  later request, and discarded the excess.

**Security.** The VM process now holds descriptors of shared files. This gives an attacker who
controls it no additional access, because the server would execute the same transfers. The
descriptors are those that the guest has opened, with the same access mode. Only regular files are
passed, so no descriptor leads to another file.

**Rejected.**

- *`splice` from the file to the socket.* It avoids two of the three copies of a read, but no
  wakeup.
- *Several server threads.* Each request still needs two wakeups. A fork also needs a server with a
  single thread.
- *The descriptor with the first transfer.* Creations of small files fall by 4%, from 3,109 to 2,985
  files/s.
- *Requests in an io_uring*, as for disks. Most reads come from the page cache, where a system call
  is faster ([0123](0123-synchronous-disk-io-on-tmpfs-and-queue-polling.md)).

**Evidence.** In 30 interleaved runs, Kiln is ahead of Cloud Hypervisor 55.0 with `virtiofsd` 1.15.0
in all six workloads of the benchmark, and no intervals overlap
([results](../benchmarks/pentium-j5040.md#shared-directories)). It has 1.7 to 1.9 times the IOPS for 4 KiB blocks,
1.2 times the throughput for reads of 1 MiB, and 3.3 times for writes.

The following smaller series include the previous version of Kiln. Lab host, 25 December 2026: `fio`
with direct I/O unless noted, one 512 MiB file on a tmpfs, 1 vCPU, 512 MiB of memory. Cloud
Hypervisor 55.0 uses `virtiofsd` 1.13.2 with one request queue. The results are medians of
interleaved boots with 0.5 s for each workload. "Before" includes the fix for the size of reads.

All threads on two CPUs, 5 boots:

| Guest I/O | Before | Kiln | Cloud Hypervisor |
|---|---:|---:|---:|
| 1 MiB read, QD1 | 1,371 MiB/s | 3,227 MiB/s | 2,834 MiB/s |
| 1 MiB read, QD8 | 1,365 MiB/s | 3,278 MiB/s | 3,047 MiB/s |
| 1 MiB write, QD1 | 1,089 MiB/s | 2,295 MiB/s | 695 MiB/s |
| 1 MiB write, QD8 | 1,037 MiB/s | 2,387 MiB/s | 724 MiB/s |
| 1 MiB read, through the page cache of the guest | 996 MiB/s | 2,111 MiB/s | 2,017 MiB/s |
| 4 KiB random read, QD1 | 16,323 IOPS | 45,510 IOPS | 27,133 IOPS |
| 4 KiB random read, QD32 | 15,257 IOPS | 150,311 IOPS | 69,151 IOPS |
| 4 KiB random write, QD1 | 14,512 IOPS | 42,770 IOPS | 26,161 IOPS |
| 4 KiB random write, QD32 | 15,095 IOPS | 140,387 IOPS | 65,528 IOPS |

All threads on one CPU, 4 boots with 0.4 s for each workload:

| Guest I/O | Before | Kiln | Cloud Hypervisor |
|---|---:|---:|---:|
| 1 MiB read, QD1 | 957 MiB/s | 3,495 MiB/s | 2,961 MiB/s |
| 1 MiB write, QD1 | 977 MiB/s | 2,472 MiB/s | 710 MiB/s |
| 4 KiB random read, QD1 | 12,555 IOPS | 29,065 IOPS | 23,320 IOPS |
| 4 KiB random read, QD32 | 12,529 IOPS | 78,386 IOPS | 25,497 IOPS |
| 4 KiB random write, QD32 | 12,288 IOPS | 73,248 IOPS | 24,873 IOPS |

The results of Kiln are higher than all results of Cloud Hypervisor, with two exceptions, both on
two CPUs: reads through the page cache, whose ranges overlap, and one of the five boots of 1 MiB
reads at QD8.

**Costs.**

- A shell in the guest reads 3,846 instead of 3,922 small files per second (median of 7 boots). It
  creates 3,061 instead of 3,077, which is within the spread.
- Each shared directory has one more thread.
- With extended attributes, 4 KiB writes remain at 14,667 IOPS, against 43,081 IOPS without them (2
  vCPUs, medians of 5 boots).
- Metadata operations are as slow as before, because the server handles them.
