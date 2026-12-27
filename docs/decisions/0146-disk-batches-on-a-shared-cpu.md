# 0146: Disk batches on a shared CPU

**Context.** If the worker and a vCPU share a CPU, the wakeup of the worker preempts the vCPU at
each doorbell. The worker then serves a single request. Interrupt coalescing
([0124](0124-adaptive-interrupt-coalescing-for-disks.md)) should collect a batch, but the worker
polled the queue while it held one. The driver could not run during this time, so each batch stalled
and coalescing switched itself off. On one CPU, Kiln was therefore slower than Cloud Hypervisor at
queue depth 32. Hosts with more vCPUs than CPUs are common, so this case matters.

**Choice.** The worker has two methods to hold a batch, and finds the right one by trial.

- **Polling is the first method,** as before. It completes a batch fastest if the driver has a CPU
  of its own.
- **Sleeping is the second method.** If polling completes no batches, the worker tries to sleep for
  50 µs at a time. The driver runs in the meantime, and adds requests without a doorbell. The limit
  of 100 µs for each held request remains.
- **The worker returns to polling** if it completes a batch that way. It tries this after every 64
  batches that it held asleep.
- **Failed trials of the second method become rarer,** down to one after 16 failed trials of
  polling. A driver with one request in flight completes no batch with either method.
- **The event loop waits with a precision of nanoseconds,** through `epoll_pwait2` and a timer slack
  of 1 ns. The filter of the workers allows this additional system call. A thread that creates
  workers after its confinement, as in a fork, may also set the timer slack. The other tasks of the
  worker run while the disk sleeps. A wait without a precise timeout still uses `epoll_wait`, which
  is about 1% faster at queue depths 1 and 2.

**Rejected.**

- *`SCHED_BATCH` for the worker*, whose wakeup then does not preempt the vCPU. It reaches 113k IOPS
  at queue depth 32, but reads at queue depth 1 fall from 34k to 24k IOPS. While a process in the
  guest computes, they fall from 18k to 129 IOPS, because the worker waits for the end of the time
  slice of the vCPU.
- *`sched_yield` while the worker holds a batch.* It reaches 116k IOPS at queue depth 32, but has
  the same weakness: next to a computing process, the result falls from 20k to 8k IOPS.
- *Sleeping without polling.* With a CPU for the worker, reads at queue depth 8 fall from 145k to
  70k IOPS, because the driver often waits for the end of the sleep.
- *Shorter or longer sleeps.* On one CPU, 30 µs reach 81k IOPS at queue depth 32, 50 µs 99k and
  95 µs 107k. At queue depth 4, 30 µs are faster than 50 µs, with 49k against 43k IOPS. With a CPU
  for the worker, 70 µs are 8% slower than polling at queue depth 32, and 50 µs are not slower.

**Evidence.** Lab host, 25 December 2026, `fio` with direct I/O in the guest, one queue. Each value
is the median of several interleaved boots with 0.8 s for each workload, in IOPS.

All threads of the VM on one CPU, disk image on a tmpfs, 6 boots (5 for the last two rows). In each
row, all results of Kiln with this change are higher than all results of the other two VMMs:

| Guest I/O | Kiln before | Kiln | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---:|---:|---:|---:|
| 4k random read, QD1 | 33,605 | 33,699 | 18,340 | 16,260 |
| 4k random read, QD8 | 36,167 | 66,282 | 19,751 | 42,788 |
| 4k random read, QD32 | 40,548 | 86,942 | 22,712 | 68,275 |
| 4k random write, QD32 | 40,495 | 83,871 | 22,328 | 66,424 |
| 4k random read, QD1, next to a computing process | 17,493 | 17,846 | 9,908 | 9,962 |
| 4k random read, QD32, next to a computing process | 19,533 | 26,940 | 10,922 | 12,323 |

Other configurations of Kiln, 4 boots each:

| Configuration | Guest I/O | Before | After |
|---|---|---:|---:|
| ext4, all threads on one CPU | 4k random read, QD32 | 42,787 | 90,456 |
| ext4, 1 vCPU, 2 CPUs | 4k random read, QD1 | 44,325 | 44,474 |
| ext4, 1 vCPU, 2 CPUs | 4k random read, QD32 | 168,326 | 170,578 |
| tmpfs, 2 vCPUs, 2 queues, 2 workers, 3 CPUs | 4k random read, QD32 | 191,824 | 230,454 |
| tmpfs, 2 vCPUs, 2 queues, 2 workers, 3 CPUs | 4k random write, QD32 | 184,116 | 226,263 |

**Costs.**

- A disk on a shared CPU delays completed requests by up to 100 µs at a high queue depth, as it
  already does with a CPU of its own.
- Queue depths of up to 4 gain little on a shared CPU. The driver waits after few requests, and the
  worker cannot detect this before the end of its sleep.
