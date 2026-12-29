# 0259: Read-ahead of divided reads

**Context.** The data of a read can alternate between an overlay and the files below it
([0062](0062-overlays-for-disks.md)). The device reads one part after another. If the data is not in
the page cache of the host, each part waits for the storage. The read-ahead of Linux does not help,
because the parts in each file have gaps between them.

**Choice.**

- **The device announces all later parts at once**, as soon as one part of a read has waited for the
  storage. The announcement is the operation `POSIX_FADV_WILLNEED` through the ring. The kernel then
  reads the parts into the page cache at the same time, while the device continues as before.
- **One range for each file**, from its first to its last part. It includes sectors that another
  file contains, because one large read is faster than many small ones.
- **At most 1 MiB of a request at a time**, and at most 8 announcements in flight for each queue.
  The ring has additional entries for them, so that they never take the place of a request.
- **No announcement of files on a tmpfs, with direct I/O or from a disk server.** A tmpfs has its
  data in memory, direct I/O bypasses the page cache, and the data from a disk server may not have
  arrived yet. The same applies to a base in another format than raw, whose sectors are at other
  positions.

**Rejected.**

- *An announcement for each divided read.* A cold read of 128 KiB then takes 1.2 ms instead of 1.6
  ms, but a read from the page cache takes 0.29 ms instead of 0.25 ms. Most reads of a running
  guest's files are of the second kind.
- *A separate request for each part.* This also helps with direct I/O, but a request then needs a
  variable number of entries in the ring, and its completion depends on all of them.

**Evidence.** Lab host with an Intel Pentium J5040 and a SATA SSD (Crucial MX500), 29 December 2026.
`fio` reads 32 MiB sequentially in requests of 128 KiB with direct I/O in a guest with 1 vCPU and
512 MiB. The blocks alternate between the base and the overlay. The page cache of the host is empty
for cold reads. Medians of 4 interleaved boots, compared with Kiln 1.0.1:

| Block size, page cache | Queue depth | Before | Kiln |
|---|---:|---:|---:|
| 4 KiB, cold | 1 | 39 MiB/s | 80 MiB/s |
| 4 KiB, cold | 8 | 155 MiB/s | 207 MiB/s |
| 4 KiB, cached | 1 | 504 MiB/s | 496 MiB/s |
| 4 KiB, cached | 8 | 1,307 MiB/s | 1,255 MiB/s |

The differences of the cached reads are within the variation between runs. With blocks of 64 KiB, a
read has only two parts, and nothing changes: 161 and 164 MiB/s at queue depth 1 (cold, 14 boots).

**Costs.** The host reads up to the size of the request from each file, so a badly fragmented disk
can cause more I/O than the guest requested. Rate limits do not count the additional data. The ring
of a disk now also accepts `fadvise` for the files of this disk. A compromised VM process could use
it to remove a shared image from the page cache, which slows down other VMs, but changes no data.
