# kiln-content-server

Library for memory servers and disk servers, which supply the content of a VM on demand.

**Used by** programs that store snapshots or disk images outside the host · **Runs in** their own
process, not in that of a VM · **Linux only** · **No `unsafe`**

## The problem

A VM can start before its memory or its disk image is on the host. Kiln then requests each part from
a program of the user when the guest first accesses it. This saves most of the transfer: a test
guest read 1.8 MiB of its 64 MiB root file system to boot
([decision 0158](../../docs/decisions/0158-disk-server-protocol.md)).

Only this program knows where the content is, for example in object storage. The rest is the same for
every store:

- the messages, and the open files that accompany them;
- the order of the fetches, since a guest waits for some parts and not for others;
- clients that disconnect, stop reading or send invalid messages.

This crate implements the rest. The caller writes a function that fetches one part:

```rust
impl MemorySource for Store {
    fn fetch(&self, chunk: u64, _: &Cancellation) -> Result<Chunk, SourceError> {
        Ok(Chunk::bytes(self.download(chunk)?))
    }
}
```

The documentation of the modules `memory` and `disk` contains a complete program for each
(`cargo doc -p kiln-content-server --open`). The Go SDK has the same libraries,
[memoryserver](../../sdk/go/memoryserver) and [diskserver](../../sdk/go/diskserver).

As for all crates except `kiln-sdk`, the API can change in
[every release](../../docs/versions-and-support.md). The protocols are stable.

## Background: files instead of data

Kiln connects to the server over a *Unix domain socket*. A process can send open files over such a
socket (`SCM_RIGHTS`), and the receiver can read them although it could not open them itself. Both
protocols use this, so the content never passes through the socket:

- **Memory:** the server sends a file for each part. Kiln copies the part into the guest, and then
  tells the server that it no longer needs the file.
- **Disk:** the server sends one *cache file* with the size of the disk, which is initially a
  *hole*: a range that occupies no storage and reads as zeros. The server fills it piece by piece,
  and all VMs with the same image read the same file.

The specifications are [memory-server-protocol.md](../../docs/memory-server-protocol.md) and
[disk-server-protocol.md](../../docs/disk-server-protocol.md).

## How it works

```mermaid
flowchart LR
    vm["VM process"] <-->|"messages,<br>open files"| connection["thread of<br>the connection"]
    connection -->|"wanted and<br>expected parts"| queue["fetch queue"]
    queue --> threads["fetch threads"]
    threads -->|"fetch(number)"| source["function of<br>the caller"]
    threads -->|"result"| connection
```

- **Each connection has one thread.** It waits for messages, results and the end of the server at
  the same time.
- **Fetches run in other threads,** at most 16 at once by default. The threads start on demand, and
  are reused.
- **Parts that a guest waits for precede all others.** At most half of the fetches prefetch, so a
  waiting guest finds a free thread. The order of the prefetch comes from the caller, from Kiln (for
  memory) and from the position of the last read (for disks).
- **The VMs of an image take turns.** Each fetch for a waiting guest serves the next VM, so a VM
  that requests the whole disk does not delay the others.
- **Each part is fetched once.** For memory, this applies to each VM. For a disk, it applies to all
  VMs that share the image.
- **A `Cancellation` ends the work.** It happens for a fetch when no VM needs the result. The caller
  can check it, wait for it with a time limit, or pass its descriptor to `poll`.

The state of a memory belongs to one connection, so it needs no lock. Many connections use a disk
image, so a lock protects its state. The lock is held neither during a fetch nor while a message is
sent.

## How it fails

| Case | Memory server | Disk server |
|---|---|---|
| A fetch fails or panics | The VM ends with the error message, because a guest cannot continue without its memory | The read of the guest fails with an I/O error. The next read fetches the piece again |
| The server stops | VMs connect to the next server if the memory has an identity (`Memory::with_identity`). Otherwise, VMs with missing memory end | VMs continue, and connect to the next server |
| The host loses writes to the cache file | – | All connections with the image end, and new ones are refused. Stop the VMs, and remove the file |
| The VM disconnects | The fetches are cancelled | The fetches are cancelled after the last VM |

The library does not repeat a failed fetch, because only the store knows which errors are transient.

**A VM process can be hostile,** if a guest has taken it over. The library therefore limits what one
client can do to the server and to other VMs:

- An invalid message ends the connection. No message causes a panic.
- The server processes no further messages of a client that does not receive the answers.
- At most 64 files are open for a client, whatever window it requests.
- Each client receives its own descriptor for reading, so it cannot change the content or the open
  files of other VMs.
- A process can have at most 256 connections by default. One VM process can therefore not use up the
  open files of the server.
- The log receives at most one message a minute about each kind of failure: refused connections,
  failed ones, and a lack of resources to accept them. This message contains the last error, and the
  number of omitted ones.
- Long requests are processed in steps, between which other VMs can use the image.

The caller has to do the rest:

- Check the names of snapshots and images before using them in a path. They come from the client.
- Create one socket for each VM if a VM must not read the content of others. A process that can
  connect to a socket can request every image that the server has.
- Limit the number of processes of a forkable VM, because the limit of connections applies to each
  process.
- Run each VM as its own user, so that it cannot open the files of the server for writing.

## Compared with Firecracker and Cloud Hypervisor

| | Kiln | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---|---|---|
| Memory from another program | libraries in Rust and Go | example programs, which handle page faults themselves | – |
| Disk image from another program | libraries in Rust and Go | – | – |

With all three VMMs, a vhost-user back end can also supply a disk.

## Code map

| File | Contents |
|---|---|
| `memory.rs` | the memory server: `Server`, `Memory` and the trait `MemorySource` |
| `memory/session.rs` | the conversation with one VM |
| `memory/chunk.rs` | the content of a chunk: a file, bytes or zeros |
| `disk.rs` | the disk server, and the conversation with one VM |
| `disk/image.rs` | `Image`, which several VMs share, and the trait `DiskSource` |
| `disk/cache_file.rs` | the cache file, and the detection of lost writes |
| `disk/client.rs` | the requests of one VM, and the reports for it |
| `listener.rs` | the socket, and a thread for each connection |
| `process_limit.rs` | the limit of connections for each process |
| `connection_log.rs`, `message_limit.rs` | the log of the listener, and the limit of its rate |
| `connection.rs` | the connection to one VM |
| `read_only.rs` | the files that VM processes receive |
| `fetch_queue.rs`, `fetch_threads.rs` | the record of the fetches, and their threads |
| `runs.rs` | lists that store consecutive chunks as ranges |
| `cancellation.rs`, `signal.rs` | the end of the work, and a signal for `poll` |
| `error.rs` | the errors of a connection |

The messages are defined in [`kiln-memory-protocol`](../kiln-memory-protocol) and
[`kiln-disk-protocol`](../kiln-disk-protocol), and the socket in
[`kiln-message-socket`](../kiln-message-socket). Kiln uses the same crates for its side.

## Tests

```bash
cargo test -p kiln-content-server
```

The tests require Linux, but neither KVM nor root. They use real sockets:

- Kiln's own clients, from `kiln-paging` and `kiln-served-image`, load a memory and read a disk. The
  servers are restarted in between.
- A simulated VM sends each kind of invalid message, disconnects, or receives nothing.
- Property tests send arbitrary sequences of messages.
- The fuzz target `content_server` runs VMs with arbitrary messages. Another VM with the same disk then
  still loads the whole disk.
- `tests/open_file_limit.rs` checks that a server without free descriptors continues later.
- `tests/log_rate.rs` checks that many failed connections share a log message.

## Design decisions

- [0220](../../docs/decisions/0220-rust-library-for-memory-and-disk-servers.md): the Rust library
- [0053](../../docs/decisions/0053-the-memory-server-protocol.md) and
  [0158](../../docs/decisions/0158-disk-server-protocol.md): the protocols
- [0229](../../docs/decisions/0229-memory-server-restarts.md): restarts of memory servers
- [0302](../../docs/decisions/0302-lost-writes-to-cache-files.md): lost writes to cache files
- [0079](../../docs/decisions/0079-the-go-library-for-memory-servers.md) and
  [0160](../../docs/decisions/0160-the-go-library-for-disk-servers.md): the Go libraries
