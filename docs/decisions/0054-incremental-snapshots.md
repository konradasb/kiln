# 0054: Incremental snapshots

**Context.** Users who snapshot a VM often want to store only what changed.
[0048](0048-the-snapshot-format.md) defines the format of an incremental snapshot. Three questions
were open:

- how Kiln knows what changed;
- who specifies the parent of a snapshot;
- how a restore finds that parent.

Firecracker's incremental snapshots have to be
[merged into a full one](https://github.com/firecracker-microvm/firecracker/blob/main/docs/snapshotting/snapshot-support.md#creating-snapshots)
by hand before a VM can resume from them, and nothing in its files says which snapshot they belong
to. Cloud Hypervisor has no incremental snapshots.

**Choice.**

- **A request names the parent** by its `id`. Kiln refuses any parent other than the VM's last
  snapshot or the snapshot it was restored from. A client whose last request was lost finds out
  immediately, not at restore time.
- **A restore is given the parent directories**, in any order. Kiln resolves the chain by ID, so the
  snapshots cannot be mixed up, and a missing one is reported by name. A snapshot stores no paths,
  because it may be moved.
- **Kiln reads each page from the newest snapshot that has it**, with or without lazy restore.
  Nothing is merged, and no file is written.
- **`memory.track_changes` enables change tracking**, which is off by default. It costs nothing until
  the first snapshot or a restore, because before that there is nothing to compare against. It is
  part of the spec, so a restored VM has it too, and `overrides` can change it.
- **KVM's dirty log records what the guest wrote, and Kiln records its own writes** on behalf of its
  devices. Reading either record clears it. The machine therefore keeps the result until a snapshot
  that includes it is complete. A failed or cancelled snapshot loses nothing.
- **Change tracking starts before the first device is restored**, because devices write to guest
  memory during restore, for example to report that connections are gone.
- **Memory that was never loaded is never read.** Memory that a lazy restore has not yet provided has
  not changed. An incremental snapshot therefore does not wait for it, whatever its source.
- **A rebooted guest keeps its parent.** Its memory was cleared, so all of it counts as changed. The
  snapshot is as large as a full one, and correct.

**Rejected.**

- *Always tracking changes.* Every guest that was snapshotted once would pay for it.
- *Finding the parents through a path stored in the snapshot, or among neighbouring snapshots.* It
  works until somebody moves one of them, and then restores the wrong data.
- *Treating holes in the file as unchanged memory*: see 0048.

**Measured** on the lab host, with a mostly idle 512 MiB guest, 15 snapshots of each kind,
alternating, written to disk:

| | Median | Best | Size |
|---|---:|---:|---:|
| Full | 320 ms | 297 ms | 48 MiB |
| Incremental | 39 ms | 37 ms | 1.1 MiB |

The disk took 2.6 s for a full snapshot and 0.4 s for an incremental one. A guest that repeatedly
fills 200 MiB of its memory takes 52.4 ms per pass with tracking and 50.3 ms without. This record
said that the first pass after a snapshot takes up to 15 ms longer. Remeasured for
[0090](0090-pages-that-were-only-read.md), the penalty is much larger: 189 ms instead of 53 ms.

**Known limits.**

- KVM also counts some pages that the guest only read. This happens in the first snapshot after a
  restore that loaded all memory, or got it from a memory server.
  [0090](0090-pages-that-were-only-read.md) has the numbers, and explains why this behaviour stays.
- Each snapshot in a chain is needed for as long as any snapshot that builds on it. Since
  [0086](0086-merged-snapshots.md), a command can merge several snapshots into one.
- Disk support came later, in [0066](0066-disks-in-snapshots.md).
- A device in another process or in the kernel writes memory without Kiln knowing. Kiln therefore
  serves a network card with vhost-net itself while it tracks changes
  ([0132](0132-vhost-net-as-an-option.md)).
