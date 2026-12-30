# kiln-shared-directory

virtio-fs device for shared host directories: carries FUSE requests between the guest's queues and a
file server.

**Used by** `kiln-vmm` · **Uses** `kiln-virtio`, `kiln-file-server`, `kiln-event-loop`,
`kiln-metrics`, `kiln-unix-socket`, `kiln-confinement` · **Works on** Linux and macOS ·
**No `unsafe`**

## The problem

A guest accesses a host directory by sending FUSE requests over a virtqueue. The thread that reads
the queue has access to all guest memory. If that thread also opened files, a guest that exploited a
bug in it would have both. This device therefore opens no files: the [file
server](../kiln-file-server/README.md), in another process, does. It passes the files that the guest
has opened to the device, which then transfers their content itself. A guest reads random 4 KiB
blocks at 45,500 IOPS this way, against 16,300 IOPS through the server (Intel Pentium J5040, file on
a tmpfs, 1 vCPU, queue depth 1, median of 5 boots). [Its
README](../kiln-file-server/README.md#background-fuse-and-virtio-fs) explains FUSE and virtio-fs,
and has the measurements.

## How it works

The device has a high-priority queue and a request queue, each with 512 entries, and one register
block with the tag by which the guest mounts the directory. A worker thread serves both queues, and
no other device:

```mermaid
sequenceDiagram
    participant G as guest driver
    participant W as worker thread
    participant S as file server
    G->>W: request on a queue
    W->>S: frame header and request (writev from guest memory)
    S->>W: size and reply
    W->>G: reply (readv into guest memory), used entry, interrupt
    Note over W,S: from the second read or write of a file on
    G->>W: read
    W->>S: frame header and request
    S->>W: size, reply and the open file
    W->>G: reply
    G->>W: read
    W->>G: content (preadv from the file into guest memory)
```

- **No data passes through a buffer in the VM process.** The system calls read from and write to
  guest memory directly.
- **Neither direction blocks the worker.** If the socket is full or empty, the transfer stops in the
  middle and continues at the next event. Other devices of the same worker run meanwhile.
- **Only replies wake the worker up.** It waits for room in the socket only while the socket is full.
  Otherwise, it would interrupt the server after each request.
- **Reads and writes of a passed file skip the server.** Such a transfer blocks the worker, so each
  directory has a worker of its own. The device keeps up to 64 files. It closes a file when the
  guest does, and closes the least recently used one at the limit. If the process has few free file
  descriptors, the server continues to transfer the content.
- **Interrupts are saved at high queue depths.** The device polls the queue and holds completed
  requests for up to 100 µs, as a disk does, if this has proved useful. It completes transfers of
  64 KiB or more immediately.
- **Many requests can be in flight.** Replies arrive in the order of the requests, so a list of
  chains is the only state.
- **A snapshot or fork waits for the replies.** The device takes no new requests, and is at rest
  once the list is empty. A snapshot therefore contains no half-finished request.

## How it fails

- **A descriptor points outside of RAM, or a request exceeds 1 MiB and its headers**: the driver has
  broken the rules. The device sets `DEVICE_NEEDS_RESET`, and still collects the outstanding
  replies, so that the next driver does not receive them.
- **The file server exits, or sends an invalid reply**: every request gets `EIO`. The VM continues,
  and the metric `kiln_share_server_running` becomes 0.
- **The process has no free descriptor**: the device does not receive the file, and the server
  continues to transfer its content.
- **A transfer fails**: the guest gets the error number of the host, such as `ENOSPC`.
- **The file server does not reply**: the guest's process waits. A snapshot fails with `KILN-E0903`,
  as for any device that does not come to rest.

## Compared with Firecracker and Cloud Hypervisor

Firecracker has no virtio-fs device. Cloud Hypervisor's device hands the queues to a separate daemon
over vhost-user, which requires shared guest memory. The guest's requests then never pass through
the VMM. Both designs copy the content of a file once. The [README of the
server](../kiln-file-server/README.md#compared-with-firecracker-and-cloud-hypervisor) compares their
speed.

## Code map

| File | Contents |
|---|---|
| `lib.rs` | `SharedDirectory`: the registers, and access to the server for snapshots and forks |
| `task.rs` | the task of the worker: which requests to begin, and what happens after a failure |
| `open_files.rs` | the files from the server, and the transfers of their content |
| `activity.rs` | the counters for the metrics |
| `exchange.rs` | requests and replies in transit, including partial ones |

## Tests

```bash
cargo test -p kiln-shared-directory     # on Linux or macOS
```

- Unit tests use a driver without a guest, and a file server that the test controls.
- The fuzz target is `fuzz/src/shared_directory.rs`: arbitrary queues and arbitrary replies.
- Tests with real guests are in `crates/kiln-vmm/tests/linux_guests/shares.rs`.

## Design decisions

- [0099](../../docs/decisions/0099-shared-host-directories.md): shared host directories without
  vhost-user
- [0148](../../docs/decisions/0148-direct-access-to-shared-files.md): open files for the device
- [0258](../../docs/decisions/0258-metadata-requests-of-shared-directories.md): fewer system calls
  and wakeups for metadata requests
- [0263](../../docs/decisions/0263-file-descriptors-for-guests.md): the file descriptors that a
  guest can occupy
