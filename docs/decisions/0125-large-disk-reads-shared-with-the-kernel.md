# 0125: Large disk reads shared with the kernel

**Context.** Cloud Hypervisor 55.0 was 13% faster than Kiln for 1 MiB reads at queue depth 8 from an
image on a tmpfs. Both use io_uring for these reads, and a single thread of the kernel executes
them. During the benchmark, this thread takes all of its CPU, and the worker of Kiln 11%. The speed
of one copying thread therefore limits both VMMs.

**Choice.** The worker and the kernel share reads of more than 64 KiB from files on a tmpfs.

- **Up to two shared reads are in the kernel.** The second one keeps the kernel thread busy when the
  first completes. The worker executes the others, one after another.
- **A single read still uses the kernel thread,** so that the worker is available to other devices.
- **The limit of 1 MiB for each turn of the worker applies** (decision 0123).
- **Neither thread owns a read in advance.** The kernel receives its next read when one completes,
  so the shares follow the CPU time that each thread gets.

**Rejected.**

- *All reads in the worker.* One thread copies in this case too. An earlier build reached 3.2 to
  3.3 GiB/s, less than the kernel thread.
- *Large writes shared in the same way.* The kernel would need steps of 64 KiB (decision 0123), each
  with a switch between threads. Kiln already leads for writes.

**Evidence.** Medians of 30 interleaved runs on the lab host, 25 December 2026, `fio` with direct
I/O in the guest, disk images on a tmpfs, one queue
([samples](../benchmarks/2026-12-25-shared-large-reads.json)). The column for decision 0124 is from
the series of the day before. Bold results are the best of the last three columns, with 95%
intervals that do not overlap.

| Guest I/O | Decision 0124 | Kiln | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---:|---:|---:|---:|
| 4k random read, QD1, IOPS | 48,391 | **48,765** | 33,585 | 17,450 |
| 4k random write, QD1, IOPS | 46,393 | **47,081** | 32,887 | 20,130 |
| 4k random read, QD32, IOPS | 147,317 | **147,840** | 97,675 | 115,419 |
| 4k random write, QD32, IOPS | 142,837 | **143,034** | 97,014 | 116,664 |
| 1M sequential read, MiB/s | 3,657 | **4,281** | 3,285 | 4,184 |
| 1M sequential write, MiB/s | 2,464 | **2,432** | 1,655 | 1,501 |

Kiln leads all six benchmarks. The lead for 1 MiB reads is 2%: 4,230 to 4,307 MiB/s, against 4,124
to 4,206 MiB/s for Cloud Hypervisor.

A separate measurement compares the two builds of Kiln directly: 1 MiB sequential reads at queue
depth 8, lab host, VMM on two CPUs, `fio` for 4 s in the guest, image on a tmpfs, two runs each, 24
December 2026:

| Build | Throughput |
|---|---:|
| Kiln before | 3,650 and 3,651 MiB/s |
| Kiln | 4,197 and 4,294 MiB/s |
| Cloud Hypervisor 55.0 | 3,564 and 3,649 MiB/s |

With one CPU for all threads, the throughput rises from 2,790 to 2,880 MiB/s. At queue depth 1, it
does not change.

**Costs.** The worker takes more CPU time during large reads.
