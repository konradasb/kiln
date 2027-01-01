# The disk server protocol

A VM can start before the image of its disk is on the host. A **disk server** then fetches the
image, for example from object storage, one piece at a time and as the guest reads it. This document
is for authors of disk servers. Libraries for [Go](../sdk/go/diskserver) and
[Rust](../crates/kiln-content-server/README.md) implement everything except fetching the content.
[Disks](disks.md#disk-servers) describes the settings of the VM. [Decision 0158](decisions/0158-disk-server-protocol.md) records the rationale.

The server shares one file with Kiln, the **cache file**. It has the size of the disk, and is
initially empty. The server writes each piece to its place in the file, and tells Kiln that the
piece is ready. Kiln reads the file like any other disk image. All VMs of an image can share one
cache file, so the server fetches each piece once per host.

The guest never writes to the cache file. Its writes go to an [overlay](overlay-format.md).

An image can also be [a layer](disks.md#layers-from-a-server) of a disk, or [the file of a disk in a
snapshot](snapshots.md#disks-from-a-server). "Disk" then stands for this file in the rest of this
document. The server sends it unchanged.

## Connection

The server listens on a Unix socket of type `SOCK_SEQPACKET` (`unixpacket` in Go). Kiln connects to
it once per disk and once per layer, before the guest runs. Whoever can answer on the socket
controls the content of the disk, so give nobody else access to the directory of the socket.

For a disk that is [added to a running VM](hotplug.md#adding-a-disk), the client connects and sends
`hello`, and then passes the connection to the VM. A later connection of such a disk comes from a
helper process of the VM. The process ID of the peer therefore does not identify a VM.

Each packet is one message: a JSON object of at most 64 KiB with a single field, whose name is the
message type. A peer that receives an unknown message, or one that violates a rule in this document,
sends `failed` and closes the connection. Unknown fields in a known message are ignored.

**Positions** are offsets into the image, and thus into the cache file. Positions and sizes are in
bytes. A range consists of whole pieces: its position is a multiple of `piece_bytes`, and its size
is another multiple, or reaches the end of the disk.

## Message flow

```text
 Kiln                                    server
  │ hello ─────────────────────────────────▶ │
  │ ◀──────────────────── welcome, cache file │
  │ ◀───────────────────────────────── ready │   what the file already contains
  │ want ──────────────────────────────────▶ │   the guest reads this piece
  │ ◀───────────────────────────────── ready │   that piece, and what follows it
  │ …                                        │
```

### From Kiln

**`hello`** is the first message. `image` is the name of the image from the spec of the VM. Its
meaning is up to the server, except for [the disks of a snapshot](snapshots.md#disks-from-a-server):
`ID/disk-DISK` is the file of a disk in the snapshot `ID`. A name can come from an untrusted
snapshot, so a server that uses names as paths must reject names such as `../secret`.

```json
{"hello":{"versions":[1],"image":"debian-13"}}
```

**`want`** reports that the guest is waiting for a range. The range covers all missing pieces of a
read, and can include pieces between them that are ready or already requested.

```json
{"want":{"position":71303168,"size":65536}}
```

The server answers with one or more `ready` or `unavailable` messages that cover the range. The
`ready` ranges may be much larger: the next pieces are often wanted next. Kiln can send several
`want` messages before the first answer, and the server can answer them in any order. Kiln does not
repeat a request over the same connection because of a late answer.

### From the server

**`welcome`** answers `hello`. An open file descriptor of the cache file accompanies it, passed as
`SCM_RIGHTS`. A descriptor for reading is sufficient.

```json
{"welcome":{"version":1,"disk_bytes":4294967296,"piece_bytes":65536}}
```

| Field | Meaning |
|---|---|
| `version` | The selected version, one of those in `hello` |
| `disk_bytes` | Size of the disk, a multiple of 512. The cache file has the same size |
| `piece_bytes` | Size of a piece: a power of two from 4 KiB to 16 MiB. A disk has at most 67,108,864 pieces |

The guest waits for whole pieces, so a small piece answers sooner. A large one needs fewer
messages. 64 KiB is a good start for a store on the local network, and 1 MiB for object storage.

**`ready`** reports that the cache file contains a range.

```json
{"ready":{"position":71303168,"size":4194304}}
```

- The server can send it unsolicited. This is how a server reports what the file contains at the
  start, and how it gets ahead of the guest.
- **A ready range is final.** The server must not change or remove its content while a VM uses the
  file, even over another connection.
- A range of zeros needs no data. The server leaves a hole in the file, and reports the range as
  `ready`.
- If the cache file is complete, one `ready` for the whole disk is enough.

**`unavailable`** reports that the server cannot fetch a range. The waiting reads of the guest fail
with an I/O error. If the guest reads the range again, Kiln sends another `want`.

```json
{"unavailable":{"position":71303168,"size":65536,"message":"chunk 4f1a is in no store"}}
```

### From both

**`failed`** reports that the sender cannot continue, and why. No message follows it.

```json
{"failed":{"message":"there is no image \"debian-13\""}}
```

## Restarts and errors

**For the first connection,** the server must answer `hello` within `timeout_ms`. Otherwise the VM
does not start, or the disk is not added to the running VM.

**A running VM survives a restart of the server.** Kiln connects again every 100 ms, and repeats its
`hello` and the open `want` messages. The new server must share the same cache file. Kiln compares
the device and inode numbers, and closes the connection if they differ. Kiln keeps its record of the
ready pieces, so the guest can still read them during the interruption.

**A piece that is not ready within `timeout_ms`** causes an I/O error in the guest, whether the
server is absent, fails or does not answer. The default is 60 seconds. With `on_timeout = "stop"`,
the VM ends instead.

**A server that keeps its cache file across a crash of the host** must sync the data of a piece
before it records the piece as present. Otherwise the file can contain zeros in its place.

**The host can lose data that the server has written,** for example if its storage is full. Linux
reports this to the next `fsync`, or to `sync_file_range`, once for each open file. The server must
then send `failed`, and must not offer the file again. The libraries do so. A running VM still reads
the pieces that are ready, possibly as zeros, so stop it and remove the file. [Decision
0302](decisions/0302-lost-writes-to-cache-files.md) records the rationale.

A server should expect Kiln to close the connection at any time. If the cache file is for one VM
only, the server can delete it then.

## Versions

A version is a single number. It changes when a message is added or changes meaning. Adding a field
that can be ignored does not change it. Kiln supports every version that the previous two minor
releases supported.
