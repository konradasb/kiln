# 0086: Merged snapshots

**Context.** An incremental snapshot depends on its whole parent chain
([0054](0054-incremental-snapshots.md)). A user who snapshots a VM every hour can therefore never
remove any of those snapshots, and each restore opens more files. Firecracker has a tool that writes
the changes into the base file in place, one increment at a time, and handles only memory. Nothing in
that tool's input says whether the two files belong together.

**Choice.**

- **`kiln snapshot merge` writes a new snapshot and modifies none.** VMs may still be reading their
  memory and disks from the old snapshots. If the command fails or is killed, the partial output has
  no valid state, and the other snapshots are unchanged.
- **The new snapshot takes the ID of the newest snapshot merged into it.** It is the same machine
  with the same content, so a snapshot that builds on the newest one can be restored with the new one
  in its place. The ID identifies the content, not the directory, as does the number of a merged
  layer ([0063](0063-disks-that-fork-with-their-vm.md)). For the same reason, the working set still
  applies and is copied.
- **`--since` splits the chain into two parts.** The result contains only the changes since the
  snapshot given to `--since`, and builds on that snapshot. A full snapshot can therefore be kept
  while a day of increments is merged into one.
- **Missing data is an error and never silently shrinks the result.** Without `--since`, the result
  is a full snapshot. If a parent was forgotten, the command names it, so nobody discovers months
  later that a snapshot was incomplete.
- **Disks are merged too**, using the same code as `kiln disk merge`. That code was extended to merge
  layers other than the lowest. The file still records the number of the layer below, so the result
  fits only where the original layers did.
- **The state is copied as untyped JSON**, without the types it describes. A host can therefore merge
  snapshots of guests that it could not run. An old format is upgraded to the newest.
- **The host kernel copies the data**, and holes remain holes. A file system that supports block
  sharing shares the blocks, so the result takes hardly any space.

**Rejected.**

- *Writing the changes into the oldest snapshot.* This is faster, but it destroys that snapshot and
  breaks every VM that reads from it. If it is interrupted, both snapshots are lost.
- *Assigning a new ID.* Every snapshot that builds on the newest one would then have to be modified,
  along with its checksums.
- *Exposing merge in the VM API.* Merging needs no VM, and should not require a running one.

**Evidence.** Unit tests merge chains with holes, zeros, and missing or damaged parts. On KVM, the
merged memory is byte-for-byte identical to the chain assembled by hand. Guests resume with their
memory and disks from the merged snapshot, and from snapshots that build on the one it replaces.
