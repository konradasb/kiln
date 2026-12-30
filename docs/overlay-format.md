# Overlay format

This document is for programs that create, read or merge overlays. Decisions
[0062](decisions/0062-overlays-for-disks.md) and
[0120](decisions/0120-disks-larger-than-their-image.md) give the rationale, and
`crates/kiln-overlay` contains the code.

An overlay holds a guest's writes to a disk whose own file, the base, remains unmodified. It is a
single sparse regular file:

| Offset | Contents |
|---|---|
| 0 | The header, 4096 bytes |
| 4096 | The map, in pages of 4096 bytes |
| A multiple of 1 MiB after the map, given in the header | The data |

All numbers are little-endian. A sector is 512 bytes.

## Header

| Offset | Size | Field |
|---:|---:|---|
| 0 | 8 | `KILN-OVL` in ASCII |
| 8 | 4 | Format version, 2 |
| 12 | 4 | State: 0 if a guest may write to the overlay, 1 if it is frozen, 2 if it is being frozen, 3 if it is an incomplete copy |
| 16 | 8 | Disk size in sectors |
| 24 | 16 | ID of the disk contents including this overlay, random and non-zero |
| 40 | 16 | ID of what is below this overlay: 0 for the base |
| 56 | 8 | Offset of the data, a multiple of 1 MiB |
| 64 | 8 | Size of the base in sectors, at most the disk size |
| 72 | 4024 | 0 |

Reject a file with any other value in these fields. A field that is 0 today may later indicate that
the overlay cannot be read as this document describes.

**Version 1** has no fields from offset 56 on: these bytes are 0. The base has the size of the disk,
and the data begins at the next multiple of 1 MiB after the map. To convert such an overlay, write a
header of version 2 with these values.

## Layers

When a VM is forked, its overlay is frozen and becomes a layer: the disk contents up to that point.
The VM and its children each get a new overlay on top. When one of them is forked, there are two
layers, and so on.

To read a sector, check for its bit in the overlay, then in each layer from the highest to the
lowest, and use the first one that has the bit set. If none does, the sector's data comes from the
base.

If the sector is beyond the end of the base, it reads as zeros.

Each layer's ID must match the below-ID of the next layer up, and the lowest layer has a below-ID
of 0. Otherwise a layer is missing or has been replaced: reject the disk.

The layers of a disk can have different sizes, because the disk may have grown between two forks. A
layer is never larger than the next one up. The base size is the same in all of them, and must match
the actual base. The offset of the data can differ in each file.

Layers can be merged into one, which holds, for each sector, the data from the highest layer that
has it. The merged layer takes the ID and the disk size of the highest layer merged into it, and the
below-ID of the lowest.

## Map

The map has one bit for each sector of the disk. The bit for sector `n` is bit `n % 8` of byte
`n / 8`, where bit 0 is the least significant. If the bit is set, the sector's data is in the
overlay. Otherwise it comes from what is below.

One map page covers 32,768 sectors, or 16 MiB. The map has as many pages as the disk needs, and the
bits past the last sector are 0. A hole in the file is a map page with no bits set.

There can be a gap between the map and the data, into which the map can grow. Kiln reserves enough
space for a disk of 1 TiB, or of 16 times the initial size if that is more. The gap is a hole, so it
occupies no storage.

## Data

Sector `n` is at offset `n × 512` from the start of the data area. The contents at the position of a
sector whose bit is clear are meaningless. The file is as long as it would be if all sectors were
present. It can be shorter if the host crashed after the disk had grown, but it always contains the
data of every sector whose bit is set. Extend such a file before the first write: a hole for zeros
beyond its end would not extend it.

A sector whose bit is set and whose data is a hole reads as zeros, regardless of what is below.

## Rules for writers

1. **Data before its bit.** Make the data durable with `fdatasync`, then write the map, and then
   make the map durable. A bit that reaches storage without its data hides the base's data and has
   nothing to replace it. Kiln performs this sequence whenever the guest requests a flush.
2. **Bits are only ever set.** A partially written map page is therefore still correct throughout,
   so no journal is needed.
3. **What is below does not change.** An overlay does not identify its base, apart from its size.
4. **Nobody writes to a frozen overlay.** Other overlays may be stacked on it. Its map and data are
   made durable before anything is made durable in an overlay on top.

## Growing the disk

1. Extend the file to its new length.
2. Write a header with the new disk size. Its offset of the data stays the same, and limits the size
   of the disk.
3. Use the new sectors. They read as zeros until they are written.

Make the header durable before any bit of a new sector. The sequence for a flush does so, because it
syncs the file before it writes the map. A disk never shrinks.

## Freezing an overlay

1. Write 2 to the header. From then on, write nothing to the overlay except the map. This step
   needs no sync. Other processes can now read the overlay, provided that they get the map from its
   writer.
2. Make the data durable, then the map, as for a flush.
3. Write 1 to the header, and make that durable. Only then may an overlay on top be flushed.

If the host crashes during this sequence, the header contains 0 or 2, and the overlay holds at least
what had already been flushed. If the header contains 2 and no process has the file open, make the
file durable and then write 1. Anything written to an overlay on top was never flushed, so that
overlay's map is empty.

A zero-length file is the overlay of a disk that has never been written to. `truncate -s 0`
therefore resets a disk, as does removing the file. If the header is all zeros, the file length is
correct and the map is empty, then the host crashed before anything became durable: this is also a
new overlay.

A VM snapshot can have layers too ([snapshot-format.md](snapshot-format.md)). A guest has never
written to them. The snapshot's `state` records when they are complete, so their headers do not.

An overlay does not name any other file. Whoever opens an overlay specifies what is below it, so the
contents of an overlay cannot make Kiln read other files.

## Copies of a live migration

A live migration can [copy an overlay](migration.md#copied-overlays) to another host, while the
guest writes to it. The copy has a random ID of its own. Its below-ID is that of the layers in the
spec of the disk, so it also contains the sectors of all other layers.

1. Write a header with the state 3, and make it durable before any data.
2. Write the data in any order, and make it and the map durable as for a flush.
3. When all sectors are durable, write 0 to the state, and make that durable.

If the state is 3, the overlay lacks sectors, or they are older than others: reject it. Kiln 1.0
does not know this state, and rejects the file as damaged.

## Copying an overlay

Copy the file while no VM has it open, or while its VM is paused, immediately after a snapshot of
the VM has been written. Preserve the holes, for example with `cp --sparse=always`: the file's
apparent size is larger than the disk, but it usually occupies little space.
