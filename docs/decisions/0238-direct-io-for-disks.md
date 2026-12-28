# 0238: Direct I/O for disks

**Context.** Disks use the page cache of the host
([0129](0129-default-io_uring-setup-and-page-cache-for-disks.md)). On a host with many VMs, the
cache of all disks competes for the free memory, and a write of one guest can wait for the modified
pages of another one. Some operators prefer predictable memory use and latency to a cache. Cloud
Hypervisor has the option `direct=on` for this.

`O_DIRECT` requires aligned positions, sizes and addresses. A guest can send any request, and the
kernel would refuse the unaligned ones with an error.

**Choice.** `direct_io = true` in the spec of a disk opens all its files with `O_DIRECT`: the image,
its referenced files, the layers and the overlay. The default stays the page cache.

- **Alignment.** Kiln queries the required alignment of each file with `statx` (`STATX_DIOALIGN`),
  and uses the coarsest for the whole disk. If the kernel does not report the alignment (before
  Linux 6.1, or for some file systems), Kiln assumes 4096 bytes. A file system without direct I/O, a
  tmpfs, and blocks of more than 4096 bytes are errors at the start.
- **Aligned requests** reach the kernel unchanged, with the buffers of the guest. A Linux guest with
  a file system of 4 KiB blocks sends almost only such requests.
- **All other requests** proceed in steps through an aligned buffer of 64 KiB. Each queue has at most
  16 of them, which are created when they are first needed. Further unaligned requests wait.
- **A write of a part of a block** reads the block, changes it and writes it. This is only necessary
  if the block is larger than a sector of 512 bytes. All writes to such a disk claim their blocks,
  also across queues. A write whose block is claimed waits, without occupying the worker.
- **Metadata,** such as the map of an overlay and the tables of a qcow2 image, passes through an
  aligned buffer too. So do the copies for snapshots.
- **Method.** io_uring executes all requests. The worker does not execute small writes itself
  ([0130](0130-small-disk-writes-in-a-worker-of-the-disk.md)), because each would wait for the
  storage. Without io_uring, the synchronous system calls use the same buffers.
- **Flushes** remain necessary, because direct I/O does not empty the volatile cache of a drive.
  They are the same `fdatasync` as before.

The parts of the disk and the operations of the VM behave as follows:

| Part or operation | Behaviour |
|---|---|
| Raw image that the guest writes to | Its size must be a multiple of the block size, also after a resize. A write to an incomplete last block would extend the file |
| Read-only image or layer | Any size, because a read can end at the end of the file |
| `server`, `layer_server` | Refused. The disk server writes its cache file through the page cache and shares it with other VMs |
| `/dev/fd/N` | Kiln opens the file again through `/proc/self/fd`, with flags of its own. The flags of the client's descriptor never change. If Kiln cannot open the file again, the descriptor itself must have `O_DIRECT` |
| Hotplug, fork, merged layer | The client opens the new files, and must use `O_DIRECT`. The SDKs and `kiln` read this from the spec. The confined process cannot call `statx`, so it assumes blocks of 4096 bytes |
| Snapshot | Reads the overlay with direct I/O. Kiln writes the files of the snapshot through the page cache |
| Restore | Opens the files of the snapshot as layers with `O_DIRECT`. The overrides can change `direct_io` |
| Discard, write-zeroes | Unchanged. The file system orders them with direct I/O |

**Consequences.**

- VMs without the option have the same requests, threads and seccomp filters as before. The filters
  of VMs with the option are the same too: every system call was already allowed.
- Repeated reads reach the storage, unless the guest has the data in its own page cache.
- After a fork or for an added disk, a write of less than 4 KiB needs a read first, even if the drive
  has blocks of 512 bytes.
- Some file systems use the page cache despite `O_DIRECT`, for example btrfs for writes to files with
  checksums. Kiln cannot detect this.
- A snapshot on a tmpfs cannot be restored with the option. The error names the override.

**Rejected.**

- *The buffered path for unaligned requests,* with a second descriptor. A page in the cache can be
  written after a direct write to the same block, and would then restore the old content of
  neighbouring sectors. The second descriptor would also need its own place in the protocols for
  forks and hotplug.
- *`F_SETFL` on passed descriptors.* The flags belong to the open file description, which the client
  shares. The filters would also have to allow the call.
- *An error for unaligned requests.* virtio-blk permits every buffer address, and a guest does not
  expect an error.
- *Logical blocks of 4096 bytes for the guest* (`VIRTIO_BLK_F_BLK_SIZE`). An image with a partition
  table for sectors of 512 bytes would become unreadable, and a snapshot would depend on the drive.
  A guest can also ignore the value.
- *`RWF_DONTCACHE`,* which removes pages from the cache after their use. It requires Linux 6.14 and
  the support of the file system. It has no alignment, so it is a candidate for a later change.
- *Direct I/O for pmem devices.* Their guests map the page cache itself.

**Evidence.** Decision 0129 contains the only measurement, with a prototype on an Intel Pentium
J5040: 6,341 instead of 6,322 IOPS for random reads of 4 KiB of uncached data at queue depth 1, and
67,248 instead of 90,618 IOPS at queue depth 32. The finished feature is not measured yet.

**Tests.** Property tests of `kiln-direct-io` divide arbitrary requests with every alignment, and
compare the result with an array. Those of `kiln-block` do the same with a disk, with and without
io_uring. Other tests write different sectors of the same blocks from four queues at the same time,
and submit more unaligned requests than there are buffers. The fuzz target `direct_block` sends
arbitrary requests. A Linux guest writes and reads aligned and unaligned data in
`linux_guests/direct_io.rs`.
