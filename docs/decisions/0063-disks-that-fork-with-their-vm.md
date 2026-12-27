# 0063: Forkable disks

**Context.** The clones of a fork ([0058](0058-a-forked-vm-is-a-forked-process.md)) resume with the
parent's memory, which holds the guest's file system state. Each clone therefore needs the disk as
it was at that instant, and a disk that nothing else writes to. Copying the disk would take longer
than the fork itself. Overlays ([0062](0062-overlays-for-disks.md)) keep guest writes in a separate
file. Neither Firecracker nor Cloud Hypervisor can fork a running VM.

**Choice.**

- **The parent's overlay is frozen.** It is never written again. It becomes a layer in the disks of
  the parent and all children, and each of them writes to a new overlay on top. A disk then consists
  of its base, up to 16 layers and an overlay: `path`, `layers` and `overlay` in the spec. If the
  guest has written nothing since the last fork, the layers stay unchanged, so a paused VM can be
  forked any number of times.
- **A frozen overlay is durable.** The parent makes it durable while its guest is paused. A child
  whose guest requests a flush then only has to flush its own file, and no process has to report its
  flush progress to another. The host starts writeback while the guest is still running, to leave
  less to write during the pause.
  [Decision 0064](0064-a-fork-does-not-wait-for-the-storage.md) has changed this: the overlay
  becomes durable after the fork.
- **The caller of the fork creates the new files,** for the children and for the parent, because a
  VM process is not allowed to open anything. The library records in each VM's spec which files back
  its disks from then on.
- **Children have read-only access to the layers.** Otherwise, a guest that had taken over its VM
  process could change what the other VMs read. Kiln therefore opens each overlay twice at startup,
  and passes on the read-only file.
- **Each overlay has a random ID, and records the ID of what is below it.** With a layer missing or
  out of order, a guest would see a mixture of old and new sectors, and would destroy its file
  system with the next write. Kiln refuses such a stack. The header also marks an overlay as frozen,
  so that a VM started with its pre-fork configuration does not write to data that others build on.
  An overlay still names no file.
- **At most 16 layers.** A request searches the layers one at a time, which costs about 15 ns per
  layer on an Intel Pentium J5040 server: 0.25 µs for 16, where a 4 KiB request takes 9 µs in total.
- **`kiln disk merge` merges several layers into one.** Layers never change, so merging needs no VM
  and disturbs none. The merged layer takes the ID of the last layer merged into it, because the
  disk has the same content with either. Overlays on top of that layer therefore also fit on the
  merged one.
- **A disk that is written to directly cannot be forked,** and the error says to give it an overlay.

**Rejected.**

- *Copying the overlay for each child.* This is fast only for small overlays. It would be a good
  approach on file systems that share blocks between files, but ext4 is not one of them.
- *Copy-on-write of blocks between parent and child, as for memory.* The disks would depend on each
  other's processes indefinitely.
- *Automatic merging when there are too many layers.* Merging takes as long as copying the contents
  of the layers, and the guest would be paused for that long. [Decision
  0166](0166-merged-layers-for-a-running-vm.md) adds a merge on request, without this pause.

**Measured** with a release build on the J5040 server, using a guest with 256 MiB and one vCPU, and
36 forks per case with the files on the machine's SATA disk. The figures are indicative only. Guest
pause time:

| | Median | Longest |
|---|---:|---:|
| No disk with an overlay | 4.5 ms | 5.3 ms |
| One disk with an overlay, nothing written to it | 5.1 ms | 7.9 ms |
| One disk with an overlay, guest repeatedly writing 1 MiB | 31 ms | 1,782 ms |

With all files in memory, a complete fork took 3.0, 4.5 and 3.6 ms respectively (median of 24),
which is within the noise. On the SATA disk, it took 4.7, 5.4 and 92 ms: the host does most of the
writing while the guest is still running, and the child has to wait for that too.

**Evidence.** Parent and children write to one disk, both at device level and as Linux guests in
three processes confined in the same way as real VM processes. All of them see what the parent wrote
without a flush, and from then on only their own writes. The parent can be snapshotted, restored,
and started again with its current spec. Layers that are missing, swapped, foreign or not frozen are
refused. A fuzz target reads arbitrary files as layers.

**Known limits.**

- **A write-heavy guest is paused for as long as the storage takes,** which has no upper bound, as
  the table shows. [Decision 0064](0064-a-fork-does-not-wait-for-the-storage.md) solves this.
- A running VM that is forked more than 16 times, with writes in between, has to be restarted with
  merged layers. [Decision 0166](0166-merged-layers-for-a-running-vm.md) removes this limit.
- Layers are never removed: Kiln does not know which specs and snapshots name them.
