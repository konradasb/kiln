# kiln-disk-protocol

Protocol between a VM and a disk server, for disk images on demand.

**Used by** [`kiln-served-image`](../kiln-served-image/README.md), which implements Kiln's side,
[`kiln-sdk`](../kiln-sdk), which connects a new disk of a running VM, and
[`kiln-content-server`](../kiln-content-server/README.md), a library for servers ·
**Any operating system** · **No `unsafe`**

## The problem

A disk image of several GiB can be in object storage, although a guest reads only a small part of it
during its boot. The guest should start before the whole image is on the host. Only the user's own
program knows how to fetch the image. This program is called a *disk server*, and this crate defines
how Kiln talks to it.

The full specification, for authors of disk servers, is
[docs/disk-server-protocol.md](../../docs/disk-server-protocol.md).

## How it works

The server shares one file with Kiln, which has the size of the disk. The server fills the file, and
Kiln reads it:

```mermaid
sequenceDiagram
    participant G as Guest
    participant K as Kiln
    participant S as Disk server
    K->>S: hello (image)
    S->>K: welcome (sizes) + cache file
    G->>K: read of a missing piece
    K->>S: want (range)
    S->>S: fetch the range into the file
    S->>K: ready (range)
    K->>G: data from the file
```

- **The disk is divided into pieces of the same size,** from 4 KiB to 16 MiB. Kiln keeps one bit per
  piece, so a read of a ready piece needs no message.
- **The data does not pass through the socket.** All VMs with the same image can share one file, and
  its page cache in the memory of the host.
- **A ready piece never changes.** Messages can therefore be repeated, and the server can be
  restarted while the VM runs.

## How it fails

`Pieces` rejects sizes that the protocol does not allow, and ranges that do not consist of whole
pieces. The [specification](../../docs/disk-server-protocol.md#restarts-and-errors) describes the
effect of a failed server on the guest.

## Compared with Firecracker and Cloud Hypervisor

Neither can fetch a disk on demand. Users of both have asked for it (Firecracker #5740 and #6530,
Cloud Hypervisor #9027). With both, and with Kiln, a network block device or a vhost-user back end
can do so in a separate process.

## Code map

| File | Contents |
|---|---|
| `messages.rs` | the messages |
| `pieces.rs` | the division of a disk into pieces |
| `greeting.rs` | the first connection of a disk for a running VM, with the feature `client` |
| `server.rs` | the connection of a server for tests, with the feature `server` |

## Tests

```bash
cargo test -p kiln-disk-protocol
```

The tests parse each example message in the specification, so the document and the code cannot
diverge.

## Design decisions

- [0158](../../docs/decisions/0158-disk-server-protocol.md): the protocol, and rejected alternatives
- [0228](../../docs/decisions/0228-hotplug-of-served-disks.md): the greeting by a client
- [0220](../../docs/decisions/0220-rust-library-for-memory-and-disk-servers.md): the Rust library
