# 0196: Foreign image formats as read-only bases

**Context.** Most published cloud images are qcow2 files, and images from Hyper-V and Azure are VHD
or VHDX files. VMware uses VMDK. A user of Kiln first had to convert them with `qemu-img`. Firecracker
1.19.0 has only raw disks. Cloud Hypervisor 55.0 supports qcow2, VHDX, fixed VHD and flat VMDK images,
and writes to them. Its release notes list 40 fixes for its image formats
([fixed upstream bugs](../research/fixed-upstream-bugs.md#disk-image-formats)). Many of them concern
writes: reference counts, the order of metadata updates, and flushes.
[0062](0062-overlays-for-disks.md) rejected qcow2 for the writes of a guest for this reason.

**Choice.**

- **A foreign image is only a base.** The guest writes to an overlay of Kiln, or the disk is
  read-only. Kiln never modifies the image. Snapshots, forks, resizes and incremental copies
  therefore work as with a raw base, and the whole class of write bugs does not exist. A writable
  disk without an overlay is refused, and the error names both remedies: an overlay, or
  `kiln disk convert`.
- **The spec names the format** in `format`, and Kiln never guesses it. A guest with a raw disk can
  write any header to it. If a raw image looks like another format, Kiln logs a warning, and the
  guest still sees the raw file.
- **The spec names every file.** An image can refer to other files, such as a backing file or an
  extent, and the author of the image chooses these names. Kiln opens only files that are listed in
  `referenced_files`. A name in the image selects the listed file with the same file name, and its
  directory is irrelevant. The error for an unlisted file contains its name. Each file must occur
  exactly once, so a chain has no loops, and a typo in the list is an error.
- **All metadata is read once, at the start,** into a sorted list of extents
  ([README](../../crates/kiln-image-formats/README.md)). This happens before the confinement, by the
  thread that opens the files. A read of the guest then finds its position without a system call. For
  a mapped cluster, it is the same io_uring request as for a raw image. The seccomp filters and the
  restrictions of the rings are unchanged: the additional files are registered like overlay layers.
- **The worker thread of the disk decompresses** compressed clusters. Such a disk has its own worker
  thread, like a disk with small synchronous writes ([0130](0130-small-disk-writes-in-a-worker-of-the-disk.md)),
  and each queue keeps the last decoded clusters, up to 2 MiB. One turn of the task decodes at most
  4 MiB, so that other queues continue.
- **An image that needs a repair is refused,** such as a VHDX image with changes in its log. A replay
  of the log in memory is possible, but `qemu-img check -r all` does it once for all VMs.
- **Differencing VHD and VHDX images, and delta disks in VMDK, are refused.** They name their parent
  in several ways, among them Windows paths. Published images do not have a parent.
- **Raw disks have no additional work.** The task already distinguished disks with a disk server.
  The same enum now also contains disks with an image map.
- **A disk that is added to a running VM must be a single file.** The client opens the files and
  sends them, and the message has no list for further ones. `kiln disk convert` removes the
  dependency.
- **`kiln disk convert`** writes a sparse raw image, and **`kiln disk inspect`** prints the format,
  the size, and the names of other files. There is no conversion to qcow2: `qemu-img` does that, and
  Kiln itself never needs it.

**Limits.** A chain has at most 64 files, 4,194,304 extents and 512 MiB of level 2 tables. The
extents need at most 224 MiB. A more fragmented image is refused with the advice to
copy it with `qemu-img convert`.

**Consequences.**

- The image must not change while a VM or a snapshot uses it, like any base of an overlay.
- The start of the VM includes the read of all tables. For a 16 GiB image with clusters in random
  order, that took 3.2 ms (median of 20 reads, Apple M4, metadata in the page cache). For large and
  fragmented images, and for the lowest start latency, a raw image remains the best choice.
- A disk server serves only raw content.
- For a live migration, the image and its referenced files must exist on both hosts, like every
  base.

**Rejected.**

- *Files in the directory of the image are allowed.* In a directory with the images of several
  tenants, an uploaded image could name the image of another tenant as its backing file. OpenStack
  had two vulnerabilities of this kind (CVE-2022-47951, CVE-2024-32498).
- *An option that trusts all names in the image,* like `backing_files=on` of Cloud Hypervisor. The
  option says nothing about which files are opened, and a jail needs the list in any case.
- *Tables in a cache,* which a worker reads on demand. The first read of a cluster would need up to
  two additional requests, and errors in the tables would appear only while the guest runs. The
  memory for the map is small in comparison with that of the guest.
- *A conversion before each start.* It would copy the whole image, which is the cost that overlays
  avoid.
- *A separate process as a disk server* for these formats. Each read would pass through another
  process and a second copy of the data in a cache file.

**Evidence.** A property test compares chains of random images with an array in memory. The reader
returns the same content as `qemu-img` 11.1.4 for its images in versions 2 and 3, with clusters from
512 bytes to 2 MiB, both compression methods, extended entries, external data files, internal
snapshots and chains, for fixed and dynamic VHD and VHDX images, and for five types of VMDK images.
The fuzz targets `qcow2`, `vhd`, `vhdx` and `vmdk` read modified images. In
`linux_guests/qcow2_images.rs`, Linux boots from a qcow2 image with compressed clusters and a raw
backing file, and continues after a fork and a restore from a snapshot.
