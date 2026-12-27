# 0124: Adaptive interrupt coalescing for disks

**Context.** At queue depth 32, Kiln was slower than Cloud Hypervisor 55.0 for 4 KiB requests to
images on a tmpfs, although its worker was idle for more than half of the time. The guest was the
bottleneck. Kiln raised about one interrupt per request, because the worker is faster than the
driver and completed each request before the next one arrived. Cloud Hypervisor raised about one
interrupt for 9 requests: its requests pass through kernel threads of io_uring, which delays
completions and groups them.

**Choice.** The worker holds completed requests for a moment, and publishes several of them with one
interrupt.

- **The number of requests for each interrupt is adaptive.** The device cannot see the queue depth
  of the driver, and a held request delays a driver that waits for it. The device therefore tries a
  target, and raises it after 64 complete batches, up to 15.
- **A stall reveals a waiting driver.** If no further request completes for 30 µs, the device
  publishes the batch. After two successive stalls, the target falls below the size of the batch.
  With a single stall as the condition, timer interrupts in the guest kept the target low, and 4 KiB
  random reads at queue depth 32 reached 116k instead of 144k IOPS.
- **No request is held for longer than 100 µs.**
- **The first target is 4, and the maximum is 15.** If the target equals the queue depth, each batch
  is complete although the driver waits. Queue depth 2 lost 8% with a first target of 2.
- **Trials are rare.** At queue depth 1, one trial follows 2,048 requests. It costs about 1% of the
  throughput.

**Evidence.** Medians of 30 interleaved runs on the lab host, 24 December 2026, `fio` with direct
I/O in the guest, disk images on a tmpfs, one queue
([samples](../benchmarks/2026-12-24-interrupt-coalescing.json)). The column for decision 0123 is
from an earlier series of the same day. Bold results are the best of the last three columns, with
95% intervals that do not overlap.

| Guest I/O | Decision 0123 | Kiln | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---:|---:|---:|---:|
| 4k random read, QD1, IOPS | 49,030 | **48,391** | 33,347 | 17,746 |
| 4k random write, QD1, IOPS | 47,313 | **46,393** | 32,473 | 20,220 |
| 4k random read, QD32, IOPS | 102,191 | **147,317** | 97,240 | 116,490 |
| 4k random write, QD32, IOPS | 100,168 | **142,837** | 96,480 | 116,529 |
| 1M sequential read, MiB/s | 3,853 | 3,657 | 3,282 | **4,146** |
| 1M sequential write, MiB/s | 2,463 | **2,464** | 1,653 | 1,481 |

Cloud Hypervisor remains ahead for 1 MiB reads.

**Rejected.** *A fixed delay or number,* as in the interrupt moderation of network cards. It either
slows down queue depth 1 or gains little at queue depth 32.

**Costs.** A request that completes during a busy period can wait for up to 100 µs before the guest
sees it. This affects a guest that streams data with one thread and waits for single requests with
another.
