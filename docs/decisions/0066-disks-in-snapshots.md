# 0066: Disks in snapshots

**Context.** Snapshots did not include disks. Anyone who needed a disk along with its VM had to copy
it at the instant at which both were saved. A VM with a temporary overlay
([0065](0065-overlays-that-go-away-with-their-vm.md)) could not be snapshotted at all, as nobody can
copy that overlay. Yet this is the most useful thing to do with a sandbox: boot one, prepare it,
snapshot it and restore many VMs from that snapshot.

**Choice.**

- **A snapshot has one file for each disk that it includes, and that file is a layer** in the overlay
  format ([0062](0062-overlays-for-disks.md)), frozen from the start. A restore copies nothing: it
  opens the file read-only and stacks a new overlay on top. Any number of VMs share the file, and the
  host caches it in memory once.
- **The file holds everything above the base image and the layers listed in the spec.** The base and
  the listed layers are named files that stay in place. Everything else is copied, such as the layers
  of temporary overlays and those of earlier snapshots. A full snapshot therefore needs no other
  snapshot.
- **An incremental snapshot holds only the sectors written since its parent.** The overlay tracks
  them in a second map if `memory.track_changes` is on. The overlay's own map cannot be used, because
  rewriting a sector that is already present leaves it unchanged. A failed write counts too, as part
  of it may have reached the disk. If nothing was written, the file is empty and the snapshot reports
  `unchanged`.
- **A chain has at most 8 files per disk.** A disk can have 16 layers, and a restored VM must still
  be able to fork. The ninth incremental snapshot contains the full disk. So does a snapshot taken
  after the listed layers have changed, for example after a VM with a kept overlay was forked. Each
  snapshot records what it contains, so a restore knows where the chain ends.
- **A disk with a temporary overlay must be included in the snapshot; one with a kept overlay may
  be.** A kept overlay can be large, and stopping a VM and restoring it in the same place requires no
  copy. If a request names no file for a disk with a temporary overlay, Kiln rejects it before
  pausing the VM.
- **A restored disk that is included in the snapshot needs an empty overlay.** By default, the
  overlay is at the same path as the original one. If that overlay still contains data, the restore
  fails and explains how to specify another. The guest does not know about that data, and its file
  system would be corrupted.
- **If the new overlay is kept, the spec lists the snapshot files as layers.** The disk outlives the
  VM, and whoever opens it later must know what it consists of.
- **The parents of a snapshot are a field of the restore, not of its memory.** Disks need them too,
  even if the memory comes from a memory server.
- **The thread that writes the memory also copies the disks**, using `copy_file_range`, so a file
  system that can share blocks does so. The state is still written last, so one `fsync` per file is
  enough.

**Rejected.**

- *Freezing the overlay in place and having the snapshot refer to it*, as a fork does. The VM would
  gain a layer with each snapshot, and a snapshot could not be moved or removed on its own.
- *Listing the snapshot files in the spec of every VM.* A full snapshot of such a VM would then need
  the snapshot that the VM was restored from, at the same path.
- *Storing all disks in one file.* The individual disks could not be opened as layers.

**Evidence.** A property test performs writes, forks and snapshots in arbitrary order, and compares
every restored disk with the data written to it. Tests with guests on KVM cover three VMs restored
from one template, each with its own disk; chains that are restored and then continued; and rejection
of a kept overlay that contains data. A fuzz target builds chains with missing parts and knows which
chains are complete.

**Measured** on the lab host, writing to its SATA disk, with 15 interleaved runs of each case: a
guest with 256 MiB of memory that had written 100 MiB to its disk. The figures are indicative only
and are not a comparison with other systems.

| | Median | Best | Worst |
|---|---:|---:|---:|
| Full snapshot, including 100 MiB of disk data | 818 ms | 733 ms | 3,147 ms |
| Incremental snapshot, 4 MiB written to disk since the parent | 81 ms | 65 ms | 874 ms |
| Incremental snapshot, nothing written to disk | 36 ms | 27 ms | 288 ms |
| Restore from a chain of three, until the guest runs | 21 ms | 14 ms | 42 ms |

**Known limits.**

- The guest is paused while its disks are copied. For a full snapshot, the pause grows with the
  amount of data that the guest has written. Since
  [0106](0106-disk-copy-during-guest-execution.md), this applies only to snapshot streams.
- A disk without an overlay is never included in a snapshot, because nobody knows what was written
  to it.
- The disk files of a snapshot must be kept for as long as any VM restored from them exists, even
  with `"load": "eager"`.
