# kiln-served-image

Disk images that a disk server fetches on demand.

**Used by** `kiln-block` · **Runs in** the VM process, on a thread for each disk with a server ·
**Linux only** · **No `unsafe`**

## The problem

A guest can start before the image of its disk is on the host. A *disk server*, a program of the
user, then fetches the image one piece at a time. A test guest needed 1.8 MiB of its 64 MiB root
file system to boot ([decision 0158](../../docs/decisions/0158-disk-server-protocol.md)). Fetching
on demand leads to three requirements:

- **No incorrect data.** A piece that has not arrived is a hole in the file, which reads as zeros.
  The guest must never receive these zeros.
- **No waiting threads.** One thread serves many requests of the guest. A read of a missing piece
  can take seconds, and must not delay reads of other pieces.
- **Independence from the server.** The server can crash, restart or stop responding while the guest
  runs.

[docs/disk-server-protocol.md](../../docs/disk-server-protocol.md) specifies the messages.

## Background: a file with holes

A Linux file can be *sparse*: a range that was never written is a *hole*, which occupies no storage
and reads as zeros. The disk server creates a sparse file with the size of the disk, the *cache
file*, and passes an open descriptor of it to Kiln. The server writes to the file, and Kiln reads
it. Both use the same page cache in the memory of the host, so no data passes through the socket.

The file itself does not show whether a hole is missing or consists of zeros. Kiln therefore relies
on the messages of the server.

## How it works

```mermaid
flowchart LR
    queue["disk queue<br>(kiln-block)"] -->|"1: is the range ready?"| set["bitmap,<br>1 bit per piece"]
    queue -->|"2: register a want"| wants["waiting reads"]
    wants --> thread["thread disk-server"]
    thread <-->|"3: want, ready"| server["disk server"]
    thread -->|"4: set bits"| set
    thread -->|"5: signal the event"| queue
    server -->|writes| file[("cache file")]
    queue -->|"6: read"| file
```

- **A read of ready pieces only tests bits.** The bitmap consists of atomic words, so no lock is
  necessary. The thread sets a bit only after the server has reported the piece, and never clears
  one.
- **A read of missing pieces becomes a *want*.** The disk queue keeps the request, and continues
  with others. It submits the request to the kernel after the signal.
- **Each piece is requested once** over a connection, even if several reads wait for it.
- **Each want has its own deadline.** It starts with the read, and does not depend on the state of
  the connection.

The thread maintains the connection:

```text
              welcome
  Greeting ------------> Serving
     ^  |                   |
     |  | the connection    | the connection
     |  v fails             v fails
     +------------------- Lost
        after 100 ms
```

A restarted server must offer the same file. The thread compares the device and inode numbers, and
then repeats the open wants. If all pieces are ready, it no longer needs a server.

**Forks.** A forked VM starts with a copy of the bitmap, and opens its own connection to the server.

**Reads before the start.** The file of an overlay layer begins with a header and a map, which the
disk needs before the guest runs. `fetch_before_start` requests these pieces on the new connection
and waits for them, before the thread exists.

**Running VMs.** The process of a running VM can neither wait for a server nor connect to its socket.
For a new disk, it receives a connection on which the server has already answered, and the open
directory of the socket. `take_over` never waits. The caller supplies a function that connects to
the socket again, which `kiln-block` implements with its
[ring server](../kiln-block/README.md#the-ring-server).

## How it fails

| Case | Effect |
|---|---|
| No valid `welcome` within the timeout at the start | The disk cannot be created |
| No answer yet on the connection of a new disk | The disk is refused immediately |
| The server ends or violates the protocol | The connection is closed, and established again |
| A restarted server offers another file | The connection is refused, and attempted again |
| The server reports a piece as `unavailable` | The waiting reads fail with an I/O error |
| A piece is not ready within the timeout | The read fails, or the VM is stopped, as configured |
| The server reports a piece before it has written it | The guest reads incorrect data; Kiln cannot detect this |

## Compared with Firecracker and Cloud Hypervisor

Neither can fetch a disk on demand. Users of both have asked for it (Firecracker #5740 and #6530,
Cloud Hypervisor #9027).

## Code map

| File | Contents |
|---|---|
| `lib.rs` | `ServedImage`: connection, fork, start and registration of reads |
| `connection.rs` | the handshake, and the identity of the cache file |
| `early_reads.rs` | the reads before the thread runs |
| `fetching.rs` | the task that requests pieces, and connects again |
| `piece_set.rs` | the bitmap |
| `want.rs` | the waiting reads |
| `synchronization.rs` | the primitives for shared state, which the concurrency model replaces |
| `error.rs` | the errors |

## Tests

```bash
cargo test -p kiln-served-image
RUSTFLAGS="--cfg loom" cargo test -p kiln-served-image --test ready_pieces_model
```

The tests run a server in the same process, and advance the task step by step. A property test
compares the bitmap with a list. The fuzz target `disk_server` sends arbitrary messages, and
compares the result of each read with a model. The tests of `kiln-block` include a simulated guest
driver.

`tests/ready_pieces_model.rs` checks with [loom](https://github.com/tokio-rs/loom) that no read and
no forked VM finds a piece in the bitmap before its data is in the file, and that no read waits
forever for a piece that is ready.

## Design decisions

- [0158](../../docs/decisions/0158-disk-server-protocol.md): the protocol, and rejected alternatives
- [0228](../../docs/decisions/0228-hotplug-of-served-disks.md): disks of a running VM
- [0236](../../docs/decisions/0236-disk-layers-from-a-disk-server.md): layers of a disk
