# Snapshot format

This document is for programs that store, move or read snapshots. See
[decision 0048](decisions/0048-the-snapshot-format.md) for the rationale and `crates/kiln-snapshot`
for the code.

A snapshot is a directory containing these files:

| File | Contents |
|---|---|
| `state` | Snapshot metadata and machine state. Written last |
| `memory` | Guest memory, page by page. Sparse |
| `changed-pages` | Bitmap of the pages present in `memory`. Incremental snapshots only |
| `disk-ID` | Guest writes to the disk with that ID. Only for disks included in the snapshot |
| `working-set` | Pages that the guest needs first. Only after `kiln snapshot record` |
| `initramfs` | Guest agent and configuration of a VM from a [container image](oci-images.md). `kiln snapshot create` adds this file, and `kiln snapshot restore` copies it for the next start of the VM |

Later versions may add other files, which only Kiln uses. Copy the whole directory.

**Not included:** the disks themselves and the layers listed in the spec. These stay where they are.
If the guest wrote to a disk that is not in the snapshot, preserve that disk as it was at the time
of the snapshot, or give the restored VM a copy of it. If the disk has [an
overlay](overlay-format.md), preserving the overlay is enough.

A [memory server](memory-server-protocol.md) can provide the content of `memory`, and a [disk
server](snapshots.md#disks-from-a-server) that of the `disk-ID` files. The directory then does not
need these files.

## `state`

Two lines of JSON. The first describes the snapshot:

```json
{"kiln_snapshot":4,"id":"000102030405060708090a0b0c0d0e0f","kiln":"1.1.0","architecture":"x86_64","created":"2027-01-01T09:00:00.000Z","memory_bytes":536870912,"page_bytes":4096,"state_bytes":15,"state_crc32":"406322bd","description_crc32":"2d5bdb28"}
```

| Field | Description |
|---|---|
| `kiln_snapshot` | Format number |
| `id` | Snapshot identifier. Unique, except that a merged snapshot with the same content has the same one |
| `parent` | The snapshot holding the pages that are not in this one. Incremental snapshots only |
| `kiln` | Version of Kiln that wrote the snapshot |
| `architecture` | Guest architecture |
| `created` | Creation time |
| `memory_bytes` | Length of `memory`: the guest memory at boot and, with a `memory.max`, the range for more memory. The size of this range is a multiple of 2 GiB, so the sum can exceed `memory.max` |
| `page_bytes` | Page size |
| `changed_pages_crc32` | CRC-32 of `changed-pages`. Incremental snapshots only |
| `disks` | Disks included in the snapshot, if any: the `id` and `contents` of each |
| `state_bytes`, `state_crc32` | Length and CRC-32 of the second line, excluding the line ending |
| `description_crc32` | CRC-32 of the first line. Always the last field. Since format 4 |

**The first line is stable.** Its fields never change or disappear, whatever the format. New fields
may be added, so ignore any that you do not recognise.

**`description_crc32` verifies the first line alone,** so the `state` of a parent can be checked
without its second line. It is the CRC-32 of all bytes before `,"description_crc32"`. This text, the
eight digits and `"}` are the last 32 bytes of the line. Kiln refuses a line that does not match,
and a line in format 4 or later without this field. A program that changes the line must compute the
checksum again.

**The second line is private to Kiln.** It is JSON so that it can be inspected, but it changes with
each format. Never edit it. To give a restored VM different disks or networks, use `overrides` in
the restore request.

**A snapshot is complete when the second line matches its checksum.** Kiln writes `state` only after
the other files are on disk. Until then, `state` may exist but contain only zeros. A snapshot
interrupted by a crash has no valid `state`.

The first line has at most 4 KiB, and the second one at most 256 MiB. While a restore parses the
state, it refuses more than 256 devices of one kind, more than 64 KiB of `metadata`, and a `spec`
with more than 16 MiB of text.

## `memory`

Guest RAM with the gaps between its regions removed, so the file length equals the guest memory
size. If guest memory can grow, the last region covers the full growth range, with holes where the
guest has no memory. The second line of `state` records the address of each region and how much of
the last one the guest has.

- In a full snapshot, a hole is a page of zeros, as in any sparse file. Reading or mapping the file
  is sufficient.
- In an incremental snapshot, a hole is an unchanged page, or a changed page of zeros. Unchanged
  pages between changed ones may contain zeros instead of a hole. `changed-pages` tells which pages
  count.

## `changed-pages`

One bit per page of `memory`, in page order. The first page is the least significant bit of the
first byte. Bits after the last page are 0. A set bit means that the page is in this snapshot's
`memory`.

**Rely on this bitmap, not on the holes.** Many file copying programs turn runs of zeros into holes.
A page that had become zero would then look unchanged. In the other direction, Kiln fills small gaps
between changed pages with zeros, because one large write is faster than two small ones. The bitmap
removes the ambiguity: a marked page in a hole is zero, and the content of an unmarked page has no
meaning.

## `disk-ID`

A frozen [overlay](overlay-format.md), and therefore a layer. The disk's `contents` value states how
much the file holds:

| `contents` | Data in the file | Layer below |
|---|---|---|
| `full` | Everything the guest wrote | The highest of the `layers` in the spec, or the disk itself |
| `changes` | Sectors written since the parent | The file from the latest earlier snapshot where the disk is not `unchanged` |
| `unchanged` | Nothing: its length is 0 | |

An incremental snapshot can hold a disk in full. As in every overlay, the header records the number
of the layer below, so mismatched files are refused. From format 4, the second line of `state` also
contains the number of the highest layer of each disk. A restore and `kiln snapshot merge` therefore
refuse the file of another snapshot, even if both have the same layer below. A disk that has only
grown since the parent has `changes` without sectors, because the header records the new size.

**Neither the disk data nor the memory has a checksum,** because a restore does not read them
completely. A restore refuses a file that is missing, too short or of another type, and names it. It
does not detect changed bytes in the data, or the `memory` of another snapshot of the same size. If
you copy snapshots, compare the copies with checksums of your own.

## `working-set`

The pages that a guest needs first. A snapshot is complete without this file. Kiln adds it later on
request, with `kiln snapshot record`. The file is a single JSON object:

```json
{"kiln_working_set":1,"snapshot":"5f0c…","page_bytes":4096,"read":[[3,2]],"written":[[7,1]]}
```

| Field | Description |
|---|---|
| `kiln_working_set` | Format number of this file, which is 1 |
| `snapshot` | The `id` of the snapshot |
| `page_bytes` | Page size, which is 4096 |
| `read` | Pages that the guest only read, as ranges: first page and page count |
| `written` | Pages that the guest wrote, in the same form |

Pages are numbered as in `memory`. The ranges in each list are sorted and do not overlap.

The file is only a hint. If it is damaged, belongs to another snapshot or has an unknown format,
Kiln ignores it, logs this and restores the VM without it. It therefore has no checksum. To discard
the hint, delete the file.

## Reading a chain

An incremental snapshot needs its `parent`, which may need a parent of its own, and so on back to a
full snapshot. Each page comes from the newest snapshot that has it:

1. Check `changed-pages` of the newest snapshot. If the page is marked, take it from that snapshot's
   `memory`.
2. Otherwise, repeat with its parent, and so on. A full snapshot has every page.

For a disk, also start with the newest snapshot, and take its file and those of its parents, up to
the first one that is `full`. These files are layers: each sector comes from the highest layer that
has it.

The machine state is the `state` of the newest snapshot. The `state` of the others is not needed. To
build a full memory file from a chain, copy the pages of each snapshot over those of its parent,
from oldest to newest. Check each `parent` against the `id` of the snapshot that you use as the
parent.

`kiln snapshot merge` merges a chain, or its newest part, into one snapshot. The result has the
`id`, `created` and machine state of the newest snapshot, and the `parent` of the oldest snapshot
merged. It can replace the newest snapshot everywhere.

`kiln snapshot restore` resolves the chain itself, without writing anything: pass the parent
directories with `--parent`. Do not modify any of these directories while a VM is running that was
restored lazily from them or uses disks from them.

## Streams

A snapshot can also be a stream, for pipes and sockets. `kiln snapshot create web -` writes one, and
`kiln snapshot receive DIRECTORY` stores it as a directory. The stream contains the files of the
directory except `working-set` and `initramfs`, as a sequence of records. Each record is a line of
JSON shorter than 4 KiB, and a `data` record is followed by `bytes` raw bytes, without a line ending
after them:

```
{"kiln_snapshot_stream":1}
{"file":{"name":"state","bytes":70213}}
{"data":{"position":0,"bytes":70213}}
…70213 bytes…
{"file":{"name":"memory","bytes":536870912}}
{"data":{"position":4096,"bytes":8192}}
…8192 bytes…
{"end":{"crc32":"406322bd"}}
```

| Record | Description |
|---|---|
| `kiln_snapshot_stream` | Format number of the stream. Always the first line |
| `file` | Starts the file with this `name`, whose length is `bytes` |
| `data` | Content of the current file, at `position`. Positions increase, and blocks do not overlap |
| `end` | CRC-32 of all bytes before this line. Always the last line |

- **The order of the files is fixed:** `state`, `changed-pages` if the snapshot is incremental,
  `memory`, and the disks in the order of `disks` in `state`. All of them are present.
- **Everything between the blocks is zeros.** `state` has no gaps.
- **A stream is complete only with a matching `end` record.** Treat everything else as damaged, and
  discard what was stored from it.

The format number of the stream is independent of that of the snapshot in it.

## Version compatibility

**The snapshots of a major version of Kiln are readable by every release of that major version and of
the next.**

- The format number increases at most once per minor release, and never in a patch release.
- An older Kiln does not read a newer format. It reports which version wrote the snapshot and
  changes nothing.
- A release that drops support for a format says so in its release notes, and the preceding release
  warns when it reads that format.
- Snapshots written by a version between releases may not be readable by any other version.

`GET /v1/version` and `kiln version --output json` report which formats a Kiln build writes and
reads.

Kiln writes format 4. It also reads format 3, which Kiln 1.0 has written, and the formats 1 and 2,
which no release has written. Snapshots in these earlier formats are [in the
repository](../crates/kiln-vmm/tests/snapshots), and tests restore them.

Restoring a snapshot also requires a host CPU that provides every feature that was advertised to the
guest.
