# 0123: Synchronous disk I/O on tmpfs, and queue polling

**Context.** With disk images on a tmpfs, Kiln was slower than Firecracker 1.19.0 at queue
depth 1, and 1 MiB writes ran at two different speeds from run to run. Profiles on
the lab host show three causes:

- **Kernel threads of io_uring.** A tmpfs does not support non-blocking requests (`FMODE_NOWAIT`).
  io_uring therefore passes every request to a worker thread of the kernel. The two context switches
  take longer than the copy of 4 KiB. Firecracker's default engine calls `preadv` and `pwritev`
  directly.
- **Large writes to a tmpfs.** `generic_perform_write` of Linux 6.12 reads a byte of each remaining
  page of the source before it copies a page. The time for a write thus grows with the square of its
  size: 57% of the time for 1 MiB writes was spent in `fault_in_readable`.
- **Notifications.** At queue depth 1, each request needs a VM exit for the doorbell and a wakeup of
  the worker.

**Choice.**

- **The worker executes requests to files on a tmpfs itself.** Such a request is a copy in memory,
  and waits for storage only if the host has swapped the page out. The limit is 1 MiB for each turn
  of the worker, so that its other devices are served. Block devices are excluded: `fstatfs`
  reports the file system of their node, which is a devtmpfs with the magic number of a tmpfs.
- **Reads of more than 64 KiB stay in io_uring,** so that the worker is available. Decision 0125
  changes this.
- **Writes are split into steps of 64 KiB,** which avoids the quadratic cost.
- **The worker polls the queue for up to 50 µs after a request,** if the last 4 or more requests
  each arrived within 100 µs of the previous one. A failed poll ends the polling. If it served fewer
  than 16 requests, the number of requests before the next attempt doubles, up to 4,096. A limit of
  10 µs has no effect at queue depth 1, 30 µs works in some runs, and 50 µs in all.
- **The polling has no option.** An idle disk takes no CPU time. The specification can gain a field
  if a user needs one.

**Rejected.**

- *Synchronous I/O for all files.* On ext4, 4 KiB random writes at queue depth 1 rise from 21k to
  31k IOPS, but a write can wait for the journal or for dirty pages, and would stall all devices of
  the worker. This needs a thread for each writable disk.
- *`sched_yield` during a poll.* It costs 2 to 4% with a free CPU, and has no clear effect on a
  shared one.

**Evidence.** Medians of 30 interleaved runs on the lab host, 24 December 2026, `fio` with direct
I/O in the guest, disk images on a tmpfs, one queue
([samples](../benchmarks/2026-12-24-synchronous-disk-io.json)). The column for the previous build is
from an earlier series of the same day. Bold results are the best of the last three columns, with
95% intervals that do not overlap.

| Guest I/O | Kiln, previous build | Kiln | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---:|---:|---:|---:|
| 4k random read, QD1, IOPS | 24,115 | **49,030** | 33,453 | 17,464 |
| 4k random write, QD1, IOPS | 18,616 | **47,313** | 32,568 | 20,668 |
| 4k random read, QD32, IOPS | 100,599 | 102,191 | 97,747 | **117,049** |
| 4k random write, QD32, IOPS | 94,403 | 100,168 | 97,226 | **116,922** |
| 1M sequential read, MiB/s | 3,907 | 3,853 | 3,434 | **4,302** |
| 1M sequential write, MiB/s | 1,053 | **2,463** | 1,771 | 1,547 |

Cloud Hypervisor remains ahead at queue depth 32 (until decision 0124) and for 1 MiB reads.
In 2 of the 30 runs of Kiln's reads at queue depth 1, and in 4 of the writes, the
result is only 33k IOPS, the speed without polling. The cause was the number of
requests before the next attempt: it doubled at each failure, and fell by one with each success. The
timer interrupts of the guest cause a failure every few hundred requests. Once the number exceeded
this interval, it rose to its maximum and stayed there. Now it doubles only after a poll that served
fewer than 16 requests. None of 63 further runs fell to 33k IOPS: 62 reached 47.6k to 50.1k, and one
43k while other work of the host used the CPU of the vCPU.

**Costs.**

- During a steady sequence of requests, the worker occupies a CPU instead of sleeping between them.
- If the worker and the vCPU share one CPU, 4 KiB random reads at queue depth 32 fall from 57k to
  38k IOPS, while those at queue depth 1 rise from 19k to 34k IOPS (two runs of 1 s each, lab
  host). The probable cause is smaller batches: the wakeup of the worker preempts the vCPU at each
  doorbell. [0146](0146-disk-batches-on-a-shared-cpu.md) removes this loss.
- The filter of the worker thread allows three more system calls: `preadv`, `pwritev` and
  `fdatasync`. The control thread of a forkable VM gains `fstatfs`. All of them only apply to
  descriptors that the process already has.
