# 0120: Disks larger than their image

**Context.** Images for many VMs are small, but each VM needs its own amount of free space. A disk
with an overlay had exactly the size of its image, so the image had to be extended first, for all
VMs. `kiln resize` did not support such a disk
([0085](0085-disks-that-change-their-size.md)). The cause was the format of the overlay: the data
began directly after the map, and the length of the map follows from the size of the disk.

Firecracker has no overlays. In Cloud Hypervisor 55.0, a qcow2 image can be larger than its backing
file, but such an image cannot be resized (`resize not supported with backing files` in
`qcow/mod.rs`).

**Choice.**

- **Version 2 of the overlay format** ([overlay-format.md](../overlay-format.md)). The header
  contains the position of the data and the size of the base. Kiln still reads version 1. When it
  writes the header of such an overlay again, it writes version 2, and the data stays in place.
- **A new overlay reserves space for a longer map.** The disk can grow to 1 TiB, or to 16 times its
  initial size if that is more. The reserve is a hole in the file. It has a length of 256 MiB for
  1 TiB, and occupies no storage. Layers in snapshots and merged layers never grow, so they have no
  reserve.
- **Sectors beyond the end of the image are zeros.** Kiln writes the zeros directly to guest memory,
  without a request to the kernel. In one turn, a disk writes at most 4 MiB of zeros. Otherwise, a
  guest could delay its other devices with reads of almost 4 GiB each.
- **`size` in the spec is a minimum.** The overlay contains the actual size. After a resize, the VM
  can therefore start again with the same spec, and the disk keeps its larger size. A `size` below
  that of the image is an error. Without an overlay, `size` is an error too, because the disk is
  the image.
- **`kiln resize` extends a disk with an overlay, and never shrinks it.** The control thread extends
  the file, writes the header and then notifies the guest. The device continues to serve requests
  meanwhile.
- **A resize does not wait for the storage.** The next flush of the guest syncs the header before it
  writes map pages with new sectors. After a crash of the host, the disk can have its old size only
  if the guest has not flushed data beyond it. The header can become durable before the length of
  the file. Kiln therefore accepts a file that is shorter than usual, if it contains the data of all
  sectors in its map.
- **A layer can be smaller than the disk above it.** A fork after a resize creates such layers. Each
  file has its own position of the data, so reads, snapshots and merges determine the position for
  each file.
- **An incremental snapshot records a new size.** It contains the disk even if the guest has not
  written to it since the resize.

**Consequences.**

- An overlay of version 1 can grow only within the rounding of its data position to 1 MiB: to a disk
  of about 4 GiB if the disk is smaller than that. A request beyond this limit fails with
  `KILN-E0414`. A fork gives the disk a new overlay without this limit.
- Builds without this change refuse overlays, layers and disk snapshots of version 2.

**Rejected.**

- *A map at the end of the file, or a second map for the added part.* A resize would have to move
  the map while the guest writes to it, or each lookup would have to search several maps.
- *A map page before each 16 MiB of data.* No reserve would be necessary. However, large requests
  would be split at these pages, and the data would no longer be aligned to 1 MiB.
- *A sync during the resize.* The control thread would wait until all unwritten data of the guest is
  on the storage, and the VM would accept no other request during this time.

**Evidence.** A property test simulates crashes of the host between any two steps of writes, flushes
and resizes, without a durable file length. Another one compares restored disks with the original
after arbitrary writes, resizes, forks and snapshots. The fuzz target `overlay` extends arbitrary
files. In `linux_guests/resized_disks.rs`, Linux writes to the end of a disk of 32 MiB with an image
of 16 MiB, then of 64 MiB after a resize, and of 2 GiB after a restore from a snapshot.
