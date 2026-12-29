# 0062: Disk overlays

**Context.** Many VMs boot from the same disk image, and each writes a little to it. A copy per VM
costs time and space. Fork clones ([0058](0058-a-forked-vm-is-a-forked-process.md)) and incremental
disk snapshots need to know what has been written since a given point. Firecracker has no support
for this (its #5795). Cloud Hypervisor has qcow2 with a backing file.

**Choice.**

- **A disk can have an overlay**, `overlay = "web.overlay"` in the spec. The disk file is then
  read-only, so many VMs can share it, and all guest writes go to the overlay. A missing or empty
  overlay file is created. To reset the disk, remove the overlay.
- **A custom Kiln format**, specified in [overlay-format.md](../overlay-format.md): a header, a
  bitmap with one bit per sector, and the data, with each sector at an offset derived from its
  sector number. The file is sparse, so the host file system handles space allocation and Kiln does
  not have to. qcow2 does that allocation a second time, with multi-level tables and reference
  counts, all of which must be consistent after a crash.
- **One bit per 512-byte sector, not per larger block.** No write is smaller than the bitmap's
  granularity, so nothing is ever copied up from the base first, and no two writes wait for each
  other. The cost is memory: 4 KiB for each 16 MiB region of the disk that has been written to, so
  at most 2.5 MiB for a 10 GiB disk.
- **Data before its bit.** A flush syncs the data, writes the modified bitmap pages and syncs again.
  Bits are only ever set, so a page torn by a crash is still correct. If no new sector has been
  written since the last flush, as with a guest that overwrites the same files, one sync is enough.
  Cloud Hypervisor 55 writes the qcow2 tables and the data, then syncs both at once (`sync_caches`
  in `metadata.rs`), so a host crash in between can leave a table entry whose data is missing.
- **Group flush.** Flushes that arrive while one is in progress wait for the next one, which covers
  all of them.
- **A failed sync is never forgotten.** Linux reports such an error once, and the next sync succeeds
  without the lost data. So all later flushes fail too, until the overlay is reopened.
- **All I/O goes through the same ring**, with a second file registered in it. The worker still
  needs no system call to move data, and the ring can still do nothing but read, write and flush the
  disk's files.
- **Unflushed bitmap state is written when a VM exits and when it is snapshotted.** Until then, only
  the VM knows which sectors have been newly written. With a raw disk, the host would know. So a
  guest that powers off abruptly loses nothing, and a copy of an overlay taken after a snapshot
  contains everything the guest knows about.
- **The spec names the base; the overlay does not.** Nothing that a guest or an untrusted party puts
  into a file can make Kiln open another file.
- **A restored VM must find its overlay.** A new overlay would be missing data that the guest knows
  it wrote. `overrides` can point to a copy.

**Evidence.** The ordering logic is a separate crate that performs no I/O (`kiln-overlay`), so a
test can crash the host at any step. The test keeps an arbitrary subset of the unsynced writes,
opens what is left, and compares each sector with its contents at the last flush and since. If the
bitmap is written before the data, the test fails immediately. Linux keeps its root file system in
two overlays of one disk across several boots. A guest that writes and never flushes finds all its
data after its VM is killed, and also in a copy running beside the VM it was snapshotted from. Both
of these cases fail without the final writes.

Measured with `fio` in a guest on an Intel Pentium J5040 server: 4 KiB random I/O at queue depth 32,
with both files in memory so that only Kiln and the host kernel are measured. Values are medians of
four interleaved 2-second runs:

| | Raw disk | Overlay |
|---|---:|---:|
| Writes per second | 112,700 | 109,800 |
| Reads per second, after those writes | 113,700 | 115,600 |

The differences are smaller than the run-to-run variation. On the real disk, one write and one flush
at a time to new files ran at 35 to 120 per second without an overlay, and at 21 to 80 with one, in
five runs of 4 seconds each. That is too noisy to determine the cost of the second sync. A disk
without an overlay takes the same path as before, apart from one check per request.

**Known limits.**

- If a VM process is killed, or the host crashes, guest writes to new sectors since the last flush
  are lost. A physical disk with a write cache behaves the same way, and file systems expect it. A
  raw disk loses such writes only if the host crashes.
- A read that needs both files is performed one part after another. It is slow only if the requested
  range is badly fragmented between the base and the overlay.
  [0259](0259-read-ahead-of-divided-reads.md) reduces this cost.
- The overlay cannot shrink. [0126](0126-discard-and-write-zeroes.md) removes this limit.
- An overlay has the same size as its base. The user is responsible for supplying the correct,
  unmodified base.
- An overlay is a persistent file, so its flushes cost whatever the storage takes. For overlays that
  are deleted with their VM, see [0065](0065-overlays-that-go-away-with-their-vm.md).
- Forking a VM with an overlay requires more than one overlay; see
  [0063](0063-disks-that-fork-with-their-vm.md).
