# 0318: Identities of the disks in a snapshot

**Context.** The file of a disk in a snapshot is a layer. Its header contains a random ID of the disk
contents, and the ID of the contents below it. Kiln compares the second one with the layer below, so
a file in the wrong place of a chain is refused. Two snapshots of one VM can have the same contents
below, such as two full snapshots on the same base. If their files were exchanged, the guest resumed
with a disk that did not match its memory.

**Choice.** Format 4 contains the ID of the contents of each disk, in the optional field
`disk_identities` of the machine state. The highest layer must have this ID. Each layer identifies
the contents below it, so the comparison of one ID verifies the whole chain of layers. The check
precedes the creation of a persistent overlay. A new overlay on the wrong layers would have to be
deleted before the next restore.

| Case | Behaviour |
|---|---|
| Restore from files, a stream or a disk server | Verified when the VM opens the disk. The error names the highest layer |
| `kiln snapshot merge` | Verified. The merged layer has the ID of the highest one, so the state is copied unchanged |
| Unchanged disk | The ID of the last snapshot with a layer of the disk |
| Grown disk without new sectors | A new ID, because its layer contains the new size |
| Disk that is not in the snapshot, or has no overlay | No ID, and no check. The snapshot does not contain its state |
| Snapshot in the formats 1 to 3 | No ID, and no check. A merge does not add one |
| Migration | IDs only for temporary overlays. A persistent overlay stays in place or is copied to a new file, and is not part of the state |
| Fork | No ID. The child receives the open files of its parent |

**Rejected.**

- *A field in the first line of `state`.* Only the newest snapshot of a chain needs the ID, and no
  other program does. A field there could never be removed. It would also add 48 bytes for each disk,
  so a VM with 26 disks with IDs of 63 characters would exceed the limit of 4 KiB. Kiln 1.0 has
  the same limit, and so have the SDKs.
- *A checksum of the file.* A restore would have to read the complete disk.
- *A check by `kiln snapshot inspect`.* The command reads only `state`, and also accepts a snapshot
  without its other files.

**Limits.**

- The ID identifies the file, not its data. Changed bytes in the data are not detected.
- The base has no ID. Kiln compares only its size.
