# 0130: Small disk writes in a worker of the disk

**Context.** `io_uring` passes buffered writes to ext4 and to block devices to a thread of the
kernel. The switch to this thread and back takes longer than the copy of a few pages. The worker of
Kiln can copy the data itself, as it does for files on a tmpfs (decision 0123). Such a write
normally ends in the page cache, but it can also wait for the storage: the host delays a process
that modifies pages faster than the storage accepts them, and a commit of the file system blocks
writers.

**Choice.** The worker executes writes of up to 32 KiB itself, in a thread that serves only this
disk.

- **This applies to each disk whose image or overlay for writes is not on a tmpfs.** Reads, flushes,
  larger writes and durable writes remain in `io_uring`.
- **The disk has its own worker,** so a delayed write never stops the network or another disk. A
  disk with several queues has one worker for each queue, but at most `io.workers`, because decision
  0127 found that more workers than free CPUs make a disk slower.
- **After a write of at least 5 ms, the kernel receives all writes for ten times as long.** The
  worker then waits for the storage for at most a tenth of the time, and continues with the reads of
  the disk. Writes that the worker has already accepted go to the kernel too.
- **There is no option.**

**Rejected.**

- *The shared worker.* A single delayed write would stop all devices of the VM.
- *`RWF_NOWAIT`.* ext4 does not support it for buffered writes, which is also why `io_uring` needs
  the thread.
- *A limit of 64 KiB.* At this size and queue depth 4, `io_uring` is 12% faster (40,218 against
  35,917 IOPS, medians of 3 boots), because its thread copies while the worker accepts requests.
- *A fixed pause of 1 s after a slow write.* A single delay of 5 ms would cost the advantage for a
  second.

**Evidence.** `fio` with direct I/O in a guest with one vCPU, on the lab host (Intel Pentium J5040,
Linux 6.12, 3 CPUs for the VM), with an image of 512 MiB on ext4, in the page cache. The values are
medians of 5 interleaved boots, 25 December 2026.

| Guest I/O | Before | Now | Change |
|---|---:|---:|---:|
| 4k random write, QD1, IOPS | 29,434 | 44,914 | +53% |
| 4k random write, QD32, IOPS | 132,055 | 145,005 | +10% |
| 16k random write, QD4, IOPS | 62,645 | 72,768 | +16% |
| 32k random write, QD4, IOPS | 54,610 | 56,761 | +4% |
| 4k random read, QD1, IOPS | 43,702 | 44,210 | +1% |
| 4k random read, QD32, IOPS | 145,804 | 146,833 | +1% |
| 1M sequential write, QD8, MiB/s | 2,875 | 2,912 | +1% |

Latency of the reads in a mixture of 4 KiB random reads and writes, in 3 boots of 6 s each. The
columns contain the range of the boots:

| Queue depth | Value | Before | Now |
|---|---|---:|---:|
| 1 | 99.9th percentile | 67 to 83 µs | 61 to 102 µs |
| 1 | Maximum | 3.1 to 4.2 ms | 1.9 to 51.8 ms |
| 32 | 99.9th percentile | 419 to 618 µs | 378 to 415 µs |
| 32 | Maximum | 3.0 to 5.1 ms | 0.8 to 4.8 ms |

- The host throttles 1 MiB writes in some boots, to 14 to 716 MiB/s. This happens with both builds.
- The additional thread has no measurable effect on the start of a VM (129.6 ms against 130.2 ms
  until the init process of the guest, medians of 12). It takes 4 KiB of memory.

**Costs.**

- Each writable disk on a storage device needs a thread.
- A delayed write also delays the reads of the same disk that arrive during this write, once in each
  pause. The maximum of 51.8 ms in the table is such a case, or a delay of the storage itself.
- A pause of the VM can wait for one write.
