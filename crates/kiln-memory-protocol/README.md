# kiln-memory-protocol

Protocol between a VM and a memory server, for guest memory on demand.

**Used by** `kiln-api`, `kiln-paging`, `kiln-content-server` · **Any operating system** · **No `unsafe`**

## The problem

A VM can be restored before its memory is on the host. The guest starts at once, and each part of
the memory is fetched when the guest first accesses it. If the memory is in object storage, only the
user's own program knows how to fetch it. This program is called a *memory server*, and this crate
defines how Kiln talks to it.

The extra process is cheap. Restoring a guest with 512 MiB of memory takes 13.4 ms with a local
memory server, and 13.2 ms directly from the file (medians of 20 alternating runs on an Intel
Pentium J5040, with all data in the page cache).

The full specification, for authors of memory servers, is
[docs/memory-server-protocol.md](../../docs/memory-server-protocol.md). This crate is the version of
it that Kiln itself uses.

## Background: missing memory

Linux can suspend a thread that accesses a missing page, and notify a program through a
*userfaultfd*. The program fills in the page, and the thread continues without noticing.
[`kiln-paging`](../kiln-paging) explains this in detail.

Whoever holds the userfaultfd can write to the memory of the guest, and is responsible for every
suspended thread. If this program crashes, the guest hangs.

## How it works

Kiln keeps the userfaultfd. The memory server only answers questions:

```mermaid
sequenceDiagram
    participant G as Guest
    participant K as Kiln
    participant S as Memory server
    K->>S: hello (snapshot, memory size)
    S->>K: welcome (version, identity)
    G->>K: access to a missing page
    K->>S: want (range)
    S->>K: provide (range, offset) + open file
    K->>K: read the file into guest memory
    K->>G: continue
    K->>S: taken
```

- **Each message is a JSON object in one packet,** sent over a Unix domain socket. Authors can write
  a server in any language, and can read the messages while debugging.
- **The data does not pass through the socket.** The server attaches an open file, and Kiln reads
  the data from it. A server that caches chunks on disk passes the chunk directly.
- **Ranges are offsets in the memory file of the snapshot,** not guest addresses.
- **The server can send ranges that Kiln has not requested.** At most 64 of these messages may be
  unacknowledged, which limits the work queued in Kiln.
- **`zeros` marks a range without data,** so that nothing is copied for it.

**Restarts.** In version 2, the server names the content that it serves. After the end of the
connection, Kiln connects to the same path again, and accepts a server with the same name and size.
`present` tells this server which memory it does not have to provide.

**Versions.** `hello` lists the versions that Kiln supports, and the server selects one. Unknown
fields are ignored, so new fields need no new version. Unknown messages are errors.

## How it fails

Kiln waits for the server, and can therefore detect all of these cases:

- **The server sends an invalid message or does not respond in time:** Kiln terminates the VM with a
  specific error code. The guest cannot continue without its memory.
- **The server crashes:** in version 2, the guest waits for the next server, up to the same time
  limit. In version 1, Kiln terminates the VM.
- **The next server has other memory:** Kiln terminates the VM, because a mixture of both would
  corrupt the guest.
- **The server cannot find a range:** it sends `failed` with a message, which Kiln reports to the
  user.
- **The server is malicious:** it can provide wrong content for the guest, but it cannot read or
  write guest memory that it has not provided.

## Compared with Firecracker and Cloud Hypervisor

| | Kiln | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---|---|---|
| Memory from another program | yes | yes | no, only from a file |
| Holder of the userfaultfd | Kiln | the other program | – |
| Protocol | versioned messages in both directions | one message from Firecracker | – |
| Crash of the other program | the VM waits for its restart, up to a time limit | the guest hangs | – |

## Code map

| File | Contents |
|---|---|
| `lib.rs` | the versions and the limits |
| `messages.rs` | the messages |
| `server.rs` | a simple server for tests, with the feature `server` |
| `examples/serve_memory_file.rs` | a program that serves the memory file of a snapshot |

Kiln's side of the connection is in `kiln-paging`. Authors of memory
servers can use a library for [Rust](../kiln-content-server) or [Go](../../sdk/go/memoryserver).

## Tests

```bash
cargo test -p kiln-memory-protocol
```

- The tests parse each example message in the specification, so the document and the code cannot
  diverge.
- The fuzz target `memory_server` sends arbitrary messages to Kiln.
- `memory_server.rs` and `restarted_memory_server.rs` in `crates/kiln-vmm/tests/linux_guests`
  restore Linux guests from a server.

## Design decisions

- [0053](../../docs/decisions/0053-the-memory-server-protocol.md): the protocol, its measurements,
  and rejected alternatives
- [0079](../../docs/decisions/0079-the-go-library-for-memory-servers.md): the Go library
- [0220](../../docs/decisions/0220-rust-library-for-memory-and-disk-servers.md): the Rust library
- [0229](../../docs/decisions/0229-memory-server-restarts.md): restarts of memory servers
