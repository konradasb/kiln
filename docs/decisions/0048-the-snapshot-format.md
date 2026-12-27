# 0048: Snapshot format

**Context.** Kiln needs a single versioned format, with a better compatibility promise for older
snapshots than either of the other two projects makes. Firecracker's state encoding [does not allow
compatible
changes](https://github.com/firecracker-microvm/firecracker/blob/main/docs/snapshotting/versioning.md),
so nearly every change invalidates older snapshots. Cloud Hypervisor promises migration from the two
previous versions, and its snapshot documentation promises nothing. Clients also need to store only
the changed pages, and to restore a snapshot onto a different network.

**Choice.** [docs/snapshot-format.md](../snapshot-format.md) specifies the format and the
compatibility promise.

- **A single version number for the whole format, with migration steps between versions.** Functions
  that operate on JSON upgrade state written by older versions to the current layout, one format
  version at a time. The device and vCPU types therefore describe only the current state, with no
  versions and no optional fields for backward compatibility, and a step never changes once it has
  been released.
- **Every change increments the version number**, even one that only adds a field. An older Kiln
  that ignored unknown fields would restore a subtly broken guest.
- **JSON for the state.** The state is around ten kilobytes per VM, so its size and speed are
  negligible compared with the memory. JSON names its fields, which the migration steps need, and it
  is human-readable.
- **The first line never changes.** Every version can report what a snapshot is and which version
  wrote it, and a program that stores snapshots needs only that line.
- **A snapshot is complete if its checksum is correct.** The usual technique is to write a file
  under a temporary name and then rename it. A confined thread ([decision
  0037](0037-what-threads-may-do-with-paths.md)) cannot name any files, and can only write to the
  ones it was given.
- **A map of changed pages in addition to the holes.** Holes alone do not survive `cp
  --sparse=always`, `rsync --sparse` or most archivers, which turn runs of zeros into holes. The
  guest would then get an old page where it had zeros, and the corruption would go unnoticed. The
  map takes 128 KiB for 4 GiB of memory.
- **CRC-32**, which detects corruption but not tampering. Anyone who can write a snapshot can
  already make the guest into anything. Kiln still validates every value in the state before using
  it, because a snapshot can come from anywhere.

**Known limit.** The memory has no checksum. Computing one would take longer than everything else
combined, and lazy restores never read the whole file.

**Open.** The state itself is covered in [decision 0049](0049-what-a-restored-guest-finds.md). How a
restore locates the parents of an incremental snapshot is covered in
[0054](0054-incremental-snapshots.md).
