# 0129: Default io_uring setup, and the page cache for disks

**Context.** Decision 0014 deferred four options of disk I/O until they could be measured:
registered files and buffers, cooperative and deferred completion of `io_uring`, and direct I/O.
Registered files have been in use since then, because the restriction of a ring to the files of its
disk requires them.

**Choice.** Disks keep the default completion mode of `io_uring`, unregistered buffers and the page
cache of the host.

**Rejected.**

- *`IORING_SETUP_COOP_TASKRUN` and `IORING_SETUP_SINGLE_ISSUER`.* They have no effect beyond the
  variation between boots.
- *`IORING_SETUP_DEFER_TASKRUN`.* Its effect on reads is within the variation between boots. The
  worker itself would have to enable the ring, so its seccomp filter would have to permit
  `io_uring_register`. The worker would also need another system call for each wakeup.
- *Registered buffers.* The kernel pins them. Registered guest memory could not be reclaimed by the
  balloon or loaded lazily after a restore, and a VM would occupy its full size on the host. The
  registration saves the lookup of pages only for direct I/O.
- *Direct I/O by default.* It is not faster on the lab host, and repeated reads do not benefit from
  the memory of the host. As an option, it keeps the data of a disk out of the page cache
  ([0238](0238-direct-io-for-disks.md)).

**Evidence.** 4 KiB random I/O of `fio` with direct I/O in a guest with one vCPU, on the lab host
(Intel Pentium J5040, Linux 6.12, 3 CPUs for the VM), with an image of 512 MiB on ext4. The values
are medians in IOPS, from prototypes that were not merged.

| Guest I/O | Boots | Default | COOP | COOP, SINGLE | SINGLE, DEFER | Direct I/O |
|---|---:|---:|---:|---:|---:|---:|
| Read from the page cache, QD1 | 3 | 44,891 | 44,811 | 45,261 | 45,151 | |
| Read from the page cache, QD32 | 3 | 147,342 | 146,326 | 146,328 | 147,123 | |
| Write, QD1 | 3 | 30,574 | 29,132 | 23,284 | | |
| Write, QD32 | 3 | 129,748 | 129,793 | 132,068 | | |
| Read of uncached data, QD1 | 3 | 6,322 | 6,461 | 6,439 | | 6,341 |
| Read of uncached data, QD32 | 9 | 94,200 | 85,646 | | 102,988 | |
| Read of uncached data, QD32 | 3 | 90,618 | 99,227 | 105,139 | | 67,248 |

- For uncached data at queue depth 32, the results of a mode vary by up to a factor of 2.3 between
  boots. The ranges of all modes with the page cache overlap.
- The prototype of `IORING_SETUP_DEFER_TASKRUN` missed completions of writes, which a kernel thread
  executes. Its writes were therefore not measured.

**Costs.** None. A host with faster storage, on which interrupts for completions dominate, can give
another result.
