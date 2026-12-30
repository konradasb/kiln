# The memory server protocol

A VM can be restored before its memory is on the host. A **memory server** then locates the memory,
for example in object storage, and Kiln requests each part from it when the guest accesses it. This
document is for authors of memory servers.
[Decision 0053](decisions/0053-the-memory-server-protocol.md) records the rationale. Libraries for
[Go](../sdk/go/memoryserver) and [Rust](../crates/kiln-content-server/README.md) implement
everything except locating the memory.

The server never gets access to guest memory. It specifies which file holds the data, and Kiln reads
the data from that file.

## Connection

The server listens on a Unix socket of type `SOCK_SEQPACKET` (`unixpacket` in Go). Kiln connects to
it before the guest runs, and again after [a restart of the server](#restarts). With `/dev/fd/N` as
the `socket`, Kiln uses
[a connection that the client sends](INTERFACE.md#file-descriptors-in-place-of-paths) instead, which
no other server can continue:

```json
{
  "snapshot": {
    "path": "/snapshots/web",
    "memory": { "source": "server", "socket": "/run/memory.sock", "timeout_ms": 60000 }
  }
}
```

The command-line equivalent is `kiln snapshot restore --memory-server /run/memory.sock
--memory-timeout 60 /snapshots/web`. The snapshot directory needs only the file `state`. The
snapshot may be incremental, provided the server has all of the memory. In a jail, both paths are
relative to the jail's root. Whoever can answer on the socket controls the contents of guest memory,
so give nobody else access to the socket's directory.

Each packet is one message: a JSON object of at most 64 KiB with a single field, whose name is the
message type. A peer that receives an unknown message, or one that violates a rule in this document,
sends `failed` and closes the connection. Unknown fields in a known message are ignored.

**Positions** are offsets into the file `memory` of a full snapshot
([snapshot-format.md](snapshot-format.md)), from zero to `memory_bytes`. A server needs no knowledge
of guest addresses. Positions and sizes are in bytes, and are multiples of `page_bytes`.

## Message flow

```text
 Kiln                                    server
  │ hello ─────────────────────────────────▶ │
  │ ◀───────────────────────────────── welcome │
  │ soon ──────────────────────────────────▶ │   what the guest will probably want
  │ ◀─────────────────────────── zeros, provide │   whatever is at hand
  │ taken ─────────────────────────────────▶ │
  │ want ──────────────────────────────────▶ │   a vCPU waits for this page
  │ ◀───────────────────────────────── provide │   that page, and what is around it
  │ taken ─────────────────────────────────▶ │
  │ …                                        │
  │ complete ──────────────────────────────▶ │   all of it is there
```

### From Kiln

**`hello`** is the first message.

```json
{"hello":{"versions":[1,2],"snapshot":"000102030405060708090a0b0c0d0e0f","memory_bytes":536870912,"page_bytes":4096,"piece_bytes":2097152,"window":64}}
```

| Field | Meaning |
|---|---|
| `versions` | Protocol versions that Kiln supports for this connection |
| `snapshot` | The `id` in the snapshot's `state` |
| `memory_bytes` | Guest memory size |
| `page_bytes` | Unit of which positions and sizes are multiples |
| `piece_bytes` | Size of the host's huge pages |
| `window` | Maximum number of `provide` messages in flight, that is, not yet `taken` |

**`want`** reports that something is waiting for a range of memory. The waiter may be a vCPU, so no
message is more urgent.

```json
{"want":{"position":71303168,"size":4096}}
```

The server answers with one `provide` or `zeros` that covers the whole range, or with several that
cover it together. They may cover much more: the surrounding memory is often wanted next. Kiln never
requests a page twice over the same connection. It may request a page that is already in flight, in
which case the server need do nothing further. If all memory must be present before the guest runs
(`"load": "eager"`), Kiln sends a `want` for all of it at once.

**`soon`** lists what the guest will probably want, in order. It is a hint. It may arrive at any
time after `welcome`, more than once, and may include ranges that were already provided. Kiln sends
it if the snapshot directory has a [`working-set`](snapshot-format.md#working-set) file, and lists
the pieces that contain those pages. The working set has to be recorded from the snapshot files,
before the memory is moved to the store ([Working sets](snapshots.md#working-sets)).

```json
{"soon":{"ranges":[{"position":0,"size":2097152},{"position":71303168,"size":4194304}]}}
```

**`taken`** reports that Kiln has read the data offered by a `provide`, and will not access the file
for it again.

```json
{"taken":{"id":7}}
```

**`present`** lists memory that the guest already has, from an earlier server. Kiln sends it only
after [a restart of the server](#restarts), before any other message except `hello`. The ranges
consist of whole pieces, and do not overlap. A server does not need to provide them, even if a later
`want` includes them. A long list is split over several messages.

```json
{"present":{"ranges":[{"position":0,"size":4194304},{"position":69206016,"size":2097152}]}}
```

**`complete`** reports that all memory is present. Kiln then closes the connection. If Kiln closes
the connection without sending it, the VM has ended and the remaining memory is not needed.

```json
{"complete":{}}
```

### From the server

**`welcome`** answers `hello` and selects one of the offered versions. Everything else in this
document describes the selected version. A server that supports none of the offered versions sends
`failed`.

```json
{"welcome":{"version":1}}
```

In version 2, the server also identifies the memory. Kiln checks both fields before it uses any
memory from the server.

```json
{"welcome":{"version":2,"memory_bytes":536870912,"identity":"sha256:9f86d081884c7d65"}}
```

| Field | Meaning |
|---|---|
| `memory_bytes` | Size of the memory that the server has. It must equal the size in `hello`, but the server must take it from its own data |
| `identity` | Name of the content, of 1 to 256 bytes. Two different contents must never have the same name. A hash is suitable, and so is the ID of the snapshot if the server never stores other content under it |

**`provide`** offers data. An open file descriptor accompanies it, passed as `SCM_RIGHTS`.

```json
{"provide":{"id":7,"position":70254592,"size":2097152,"offset":0}}
```

| Field | Meaning |
|---|---|
| `id` | Number that `taken` echoes back. Any number not in use |
| `position`, `size` | Range of memory that the data covers |
| `offset` | Offset of the data in the file. Any byte offset |

- The server can send it unsolicited. This is how a server gets ahead of the guest.
- The file can be any file that supports `pread`, such as a cache file or a `memfd` that the server
  has just written. It must contain all of the data, and must not change until the `provide` is
  `taken`.
- A read of the file must not block. `timeout_ms` applies to messages, and not to `pread`: if the
  storage of the file stops responding, such as a network file system, the guest and a stop of the
  VM wait until the storage responds. Do not provide a file whose content is only fetched during the
  read, such as one of a FUSE file system.
- Each `provide` carries its own file descriptor, which may refer to the same file every time. Kiln
  closes the descriptor.
- Kiln does not re-read memory that the guest already has, but still sends `taken` for the
  `provide`. If two `provide` messages cover the same range, the data may come from either.
- **Send whole pieces if you can:** a range whose position and size are multiples of `piece_bytes`
  is mapped with huge pages, which makes the guest faster. If sending a whole piece would take much
  longer than sending only the wanted page, send the page first.

**`zeros`** declares that a range of memory contains only zeros. It needs no file and no `taken`,
does not count against the window, and uses no memory until the guest touches the range. A server
that knows of zero ranges at the start declares them immediately. Kiln does not scan provided data
for zeros.

```json
{"zeros":{"position":134217728,"size":402653184}}
```

### From both

**`failed`** reports that the sender cannot continue, and why. No message follows it. It is final:
in version 2 too, the VM ends, and does not connect to another server.

```json
{"failed":{"message":"chunk 4f1a is in no store"}}
```

## Restarts

In version 2, a server can end while VMs still load their memory, and another one can continue. The
libraries for Go and Rust select this version if the memory has an identity (`Memory.Identity`,
`Memory::with_identity`).

1. The server closes the connection without `failed`, or crashes. Kiln drops all offers that it has
   not taken yet.
2. Kiln connects to the same path again: at once, and then at least every 100 ms. Threads that
   access missing memory wait. The rest of the guest runs.
3. Kiln sends `hello` with `versions` 2 only, because a server of version 1 cannot identify its
   memory.
4. The new server sends `welcome`. If `memory_bytes` or `identity` differ from those of the first
   server, the VM ends: the guest already has a part of the memory, and a part of another one would
   corrupt it.
5. Kiln sends `present`, one `want` for each waiting access, and `soon` for the missing part of the
   working set. The new server needs no information from the previous one.

```text
 Kiln                                    server
  │ ◀───────────────────────────── end of file │   the server is restarted
  │ hello ─────────────────────────────────▶ │   over a new connection
  │ ◀───────────────────────────────── welcome │   with the same identity
  │ present ───────────────────────────────▶ │   what the guest has
  │ want ──────────────────────────────────▶ │   what the guest waits for
  │ ◀───────────────────────────────── provide │
  │ …                                        │
```

**The wait is limited.** The `timeout_ms` of a `want` continues during the interruption, and only
new memory for its range restarts it. A server that crashes repeatedly therefore cannot delay the
error. The time for which a `provide` for the range has waited in Kiln does not count. While nothing
waits for memory, Kiln connects again without a time limit.

**A pause can wait too.** KVM on aarch64 cannot interrupt a vCPU that waits for missing memory. A
pause, a fork or a new device for such a VM therefore waits until the new server has provided this
memory. The VM answers other requests in the meantime, such as `GET` and a stop. Its state remains
`running`, but the other vCPUs already stand still. On `x86_64`, the pause usually does not wait.

**The new server must not change a file from which its predecessor has sent a `provide`.** Kiln may
still be reading the file, because the end of the connection reaches it later. Create new files
instead. Deleting the old ones is safe.

**In a jail,** the new server must create its socket at the same path in the jail's root. A bind
mount of the socket itself would still refer to the socket of the old server. Mount its directory
instead.

## Errors

There is no way to tell a guest that its memory cannot be read. The VM is therefore terminated, with
the error code KILN-E0508 and the server's message, when:

- the server sends `failed`;
- the server closes the connection before `complete`, for example because it crashed, and the
  version is 1;
- a new server has other memory;
- the server violates a rule in this document, or a file does not contain the data;
- the first `hello` gets no answer, or a `want` gets no further data, for `timeout_ms`, whether the
  server is silent or absent. The default is 60 seconds. A server that needs longer than that to
  locate data should send `failed` itself.

The guest never sees incorrect memory. It waits indefinitely only if a read of a provided file does.

A server should be equally strict. It should expect the other end to close the connection at any
time, and then stop fetching memory for that VM.

## Versions

A version is a single number. It changes when a message is added or changes meaning. Adding a field
that can be ignored does not change it. Kiln supports every version that the previous two minor
releases supported. `GET /v1/version` lists the supported versions in `memory_protocol`.

| Version | Change |
|---|---|
| 1 | The only version of Kiln 1.0 |
| 2 | VMs survive [a restart of the server](#restarts): `memory_bytes` and `identity` in `welcome`, and `present` |

The server selects the version, so both sides can be updated in any order:

- **A server of version 1 with a new Kiln** selects 1 from `[1,2]`. The VM ends with the server, as
  before.
- **A new server with Kiln 1.0** receives `[1]`, and selects 1.
- **Over a connection that the client has opened,** Kiln offers only `[1]`, because it has no path
  to connect to again.
- **After a restart,** Kiln offers only `[2]`. A server of version 1 therefore refuses the
  connection with `failed`, and the VM ends. Do not replace a server of version 2 with one of
  version 1 while VMs load their memory.
