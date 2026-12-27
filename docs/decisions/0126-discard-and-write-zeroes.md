# 0126: Discard and write-zeroes

**Context.** A guest that deletes a file does not reduce the storage of its disk on the host. The
driver has to report free sectors with `VIRTIO_BLK_F_DISCARD`. `VIRTIO_BLK_F_WRITE_ZEROES` lets it
write zeros without a buffer. Firecracker 1.19.0 supports discard as an option of a drive with
synchronous I/O, and has no write-zeroes. Cloud Hypervisor 55.0 supports write-zeroes by default,
and discard as an option of a disk.

**Choice.** Every writable disk offers both features. There is no option.

- **`fallocate` through `io_uring` executes both.** A discard, and write-zeroes with the `unmap`
  flag, punch a hole. Write-zeroes without the flag uses `FALLOC_FL_ZERO_RANGE`, which keeps the
  storage. The kernel always executes them, even for files on a tmpfs, because the deallocation of
  many pages would block the worker.
- **One segment of at most 128 MiB in each request.** Linux splits larger ranges.
- **Storage without support answers `VIRTIO_BLK_S_UNSUPP`.** This covers `ZERO_RANGE` on a tmpfs and
  ranges that are not aligned to the blocks of a host device. Linux then writes the zeros itself,
  and a discard has no effect.
- **Write-zeroes on an overlay punches a hole in the overlay, and enters the sectors in its map.**
  The hole hides the base. The `unmap` flag has no effect, because an overlay is sparse in any case.
- **A discard on an overlay affects only sectors that the overlay contains.** They read as zeros
  afterwards. Sectors of the base or of a frozen layer keep their content, which the specification
  permits. A discard therefore never extends the map, and never changes the disk of a fork.
- **Snapshots of earlier releases remain restorable.** The limits of the new requests are additional
  configuration registers. A restore now compares only the registers of features that the driver
  accepted. The guest uses discard after its next boot.
- **A driver without `VIRTIO_BLK_F_FLUSH` cannot use write-zeroes.** Its writes must be durable at
  completion, and `fallocate` has no equivalent of `RWF_DSYNC`.
- **Write-zeroes without `unmap` counts against the bandwidth limit** like a write of the same size,
  because a host device without support for it receives the zeros. The other requests count only as
  operations.

**Rejected.**

- *Discard as an option.* A guest that runs `fstrim` expects an effect, and the option would be
  forgotten. The risk of the default is limited to preallocated images; see below.
- *Zeros for a discard of the whole range on an overlay.* `fstrim` of a new VM would enter every
  free sector of the base in the map, and each snapshot would then contain these sectors.

**Evidence.** Linux 6.18 guests, with images on ext4:

- `blkdiscard` of 29 MiB of a full raw disk of 32 MiB leaves less than 4 MiB of storage in use.
- `fstrim` after the deletion of a file of 16 MiB frees at least 15 MiB of an overlay.
- A property test compares arbitrary reads, writes and write-zeroes with an array, with and without
  an overlay.

**Costs.**

- A discard removes the reservation of a preallocated image. Later writes can then fail if the
  storage of the host is full.
- A deleted file of the base stays in the base. Only a new base recovers this storage.
