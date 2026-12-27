# 0173: Incremental snapshots on cloud volumes

**Context.** On AWS hosts with a gp3 volume, an incremental snapshot of an idle guest with 512 MiB
took longer with Kiln than with Firecracker 1.19.0: 37.9 and 20.0 ms on a c7g.metal host (medians of
30 interleaved runs, intervals that do not overlap). Traces of the disk requests showed two
differences between such a volume and a local disk:

- **The volume has a short queue.** It accepts 63 requests at a time. The changed pages of an idle
  guest form up to about 500 separate runs, and each run is a request. Kiln called
  `sync_file_range` to start the write-back before the sync. The call blocked until the queue had
  space for all requests.
- **The number of requests matters more than their size.** The volume was configured for 4,000
  requests per second and 1,000 MB/s.

**Choice.**

- **The sync writes the last 8 MiB of the memory file.** (Since
  [0181](0181-write-back-of-snapshot-memory-by-the-sync.md), the sync writes the whole file.) Early
  write-back still starts after each 8 MiB, so a large snapshot keeps the disk busy during the copy.
  The memory file of an idle guest is smaller, and the sync follows at once.
- **Kiln fills gaps of up to three unchanged pages with zeros.** The runs on both sides of a gap
  then form one request. `changed-pages` alone defines the changed pages
  ([0048](0048-the-snapshot-format.md)), so no reader uses the zeros. A hole is still an unchanged
  page or a page of zeros.

**Evidence.** Kiln on a c7g.metal host (Graviton3, Linux 6.12, gp3), an incremental snapshot of an
idle guest with 512 MiB. The time includes the pause request. Medians of interleaved runs with 95%
intervals:

| Kiln | Series 1 (15 runs) | Series 2 (21 runs) |
|---|---:|---:|
| Before | 34.4 ms (28.8 to 37.0) | |
| The sync writes the last part | 24.4 ms (22.3 to 27.6) | 20.5 ms (17.0 to 25.2) |
| Gaps of up to 3 pages filled as well | 20.0 ms (18.4 to 21.0) | 15.8 ms (12.7 to 18.0) |
| *Firecracker 1.19.0* | 15.2 ms (14.9 to 16.0) | 21.6 ms (15.9 to 26.8) |

The third row of series 2 also synced the files in sequence. In direct comparisons, this order made
no reliable difference: 17.8 and 16.7 ms in one series, 20.5 and 22.5 ms in another.

The series differ because the guests differ. With both VMMs, the changed pages of some guests form
about 170 runs, and those of others about 450.

**Cost.** The memory file becomes larger. In a typical guest with 1,141 changed pages in 476 runs,
the gaps contain 877 pages, so the file grows from 4.5 to 7.9 MiB.

**Rejected.**

- *Larger gaps.* With gaps of up to 7 pages, a snapshot took 19.2 ms instead of 20.0 ms (series 1,
  overlapping intervals), for a still larger file.
- *The content of the unchanged pages instead of zeros.* A read of a page that is not in memory
  would load it. In a lazily restored VM, the thread that writes the snapshot also loads the pages.
- *A dense file.* The file would be as large as the memory of the guest.
