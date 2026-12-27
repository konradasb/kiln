# 0140: virtio-pmem

**Context.** A guest that reads a file from a disk keeps a copy in its own page cache, in addition
to the copy in the page cache of the host. VMs with the same root file system therefore store the
same pages many times. virtio-pmem presents an image as a range of guest memory. With the mount
option `dax`, the guest accesses the page cache of the host without a copy.

Firecracker 1.19.0 and Cloud Hypervisor 55.0 support virtio-pmem. Both have had bugs in it: a use
after free at shutdown (GHSA-3r3x-6hgg-2m38 in Cloud Hypervisor), and lost writes beyond the end of
an image whose size is not a multiple of 2 MiB (Firecracker).

**Choice.** The list `pmem` of the spec contains up to 8 images. The crate `kiln-pmem` implements
the device, and `kiln-memory` maps the images as *attached files*.

*Modes*

- **A writable image belongs to one VM.** The mapping is `MAP_SHARED`, and Kiln holds an exclusive
  lock.
- **A read-only image is shared** between any number of VMs. Its mapping has no write permission, in
  the page tables of the process and in the KVM slot (`KVM_MEM_READONLY`). A guest cannot write to
  it even if the device has a bug.

*Memory*

- **An attached file belongs to the guest memory**, whose last user releases it. The vCPUs are among
  the users, so the mapping outlives every access of the guest.
- **The images follow all other memory**, at the next multiple of 1 GiB and not below 4 GiB. The
  range for memory hotplug is therefore never in their way.
- **Snapshots, forks, dirty tracking and memory reclaim skip attached files.** A block device or a
  vhost-net queue can access them, so that direct I/O to a DAX file works.

*Size*

- **A device consists of units of 2 MiB**, because Linux maps persistent memory in such units.
- **The rest of the last unit of a read-only image contains zeros.**
- **A writable image must consist of whole units** (KILN-E0422). Otherwise, the writes of the guest
  beyond the end of the image would be lost without an error.

*Flushes*

- **One `fdatasync` serves all waiting flushes.** The device takes the requests from the queue
  before the sync, so the sync covers all their writes.
- **A writable device has a worker thread of its own**, because a sync blocks.
- **A rate limit counts syncs.** It has no bandwidth, because the size of a flush is unknown.

*Snapshots and forks*

- **A snapshot does not contain the image**, like a disk without an overlay. Kiln syncs the image
  before the snapshot is complete. The size of the image is checked at a restore, because the device
  registers contain it.
- **A forkable VM can have only read-only images.** Parent and child would otherwise write to the
  same file system.

**Rejected.**

- *A private, copy-on-write mapping, as with `discard_writes` in Cloud Hypervisor.* The writes would
  be anonymous memory, which snapshots would have to contain. A guest can use overlayfs above a
  read-only image instead.
- *DAX by default for the root file system (`rootflags=dax`).* Linux refuses to mount a file system
  with blocks of 1 KiB with this option, so such a guest would not boot.
- *`msync` of the mapping.* It has the same effect as `fdatasync`, but the device would need access
  to the memory instead of only the file.
- *Padding a writable image to a multiple of 2 MiB.* Kiln does not change the size of a file that it
  did not create.

**Evidence.** Lab host (Intel Pentium J5040, Linux 6.12), guests with 1 vCPU on CPUs 1 to 3, and an
ext4 image with one file of 256 MiB in the page cache.

| | Disk | pmem without DAX | pmem with DAX |
|---|---:|---:|---:|
| PSS of 4 VMs with 512 MiB that have read the file | 1,290 MiB | 1,582 MiB | 590 MiB |
| 4 KiB random reads, not in the page cache of the guest, median of 5 runs | 38,000/s | 140,000/s | 388,000/s |

- **Each further VM** costs 319 MiB with a disk, and 82 MiB with DAX.
- **pmem without DAX needs the most memory**, because the guest keeps its copy. The PSS also
  includes the mapped image, which is only in the page cache with a disk.
- **A guest reads from a disk directly into a DAX file**, and finds the same data.

**Costs.** One thread for each writable image. The guest kernel needs 1.6% of the size of the image
for its page descriptors. A VM without pmem devices is unaffected.

**Known limits.**

- **A truncated image can block the guest instead of ending the VM.** On x86-64, KVM handles the
  access as an asynchronous page fault and repeats it without returning to Kiln. The VM can still be
  paused and stopped.
- **pmem devices cannot be hotplugged.**
- **Back ends of vhost-user devices do not see the images**, because a message would have to pass
  each file to them.
- **VMs that share an image can observe each other's accesses** through the CPU caches, as with
  lazily restored memory.
