# 0158: Disk server protocol with a shared cache file

**Context.** The image of a disk can be in object storage. Today the whole image must be on the host
before the VM starts, or the user needs a network block device with a server of its own. Firecracker
(#5740, #6530) and Cloud Hypervisor (#9027) have open requests for disks that are fetched on demand,
and neither implements them. [The memory server](0053-the-memory-server-protocol.md) solves the same
problem for memory.

**Choice.** A *disk server* is a program of the user that fetches the parts of an image. It shares
one file with Kiln, which has the size of the disk. Kiln reads the file as the base of the disk, and
the server fills it.

- **The connection** is a Unix socket of type `SOCK_SEQPACKET` with JSON messages, as for the memory
  server. Kiln sends `hello` with the name of the image. The server answers with `welcome`, the size
  of the disk, the size of a piece, and a descriptor of the file.
- **`want` requests a range,** and `ready` reports that the file contains one. The server can report
  ranges that Kiln has not requested. After its start, it reports what the file already contains.
- **`unavailable` reports a range that the server cannot fetch.** The waiting requests of the guest
  fail with an I/O error.
- **Kiln keeps one bit per piece.** A read of a missing piece waits without occupying the worker or
  a slot of `io_uring`. All other requests of the queue continue.
- **Ready ranges are final.** The server never changes or removes their content.
- **The guest writes to an overlay.** A disk without an overlay is read-only.

- **In the spec,** `server` contains the name of the image, the timeout and `on_timeout`, and `path`
  is the socket. All code that handles the path of a disk, such as overrides and relative paths,
  thereby applies to the socket.

**Reasons.**

- **No second copy.** Kiln reads the file directly into the guest, with the same code as for any
  other image. A ready piece costs one check of a bit.
- **One cache for all VMs of an image.** They read the same file, and share its page cache. A cache
  in each overlay would store and fetch the image once per VM.
- **No race with the writes of the guest.** Fetched data and written data are in different files.
- **Small snapshots.** The overlay contains only the writes of the guest.
- **Restarts of the server are harmless.** All messages are idempotent. Kiln connects again and
  repeats the open `want` messages. The new server must share the same file, which Kiln compares by
  its device and inode number.

**Failures.** A disk can report an error, unlike memory. While the server is absent or silent, the
guest waits. After `timeout_ms`, the request fails, or the VM ends if `on_timeout = "stop"`.

The library for authors of servers is [decision 0160](0160-the-go-library-for-disk-servers.md).

**Measurements.** The time from the start of `kiln run` to the first line of the init program, on
an Intel Pentium J5040 server, with one vCPU, 256 MiB of memory and a root filesystem of 64 MiB.
The test server uses the Go library and delays each fetch by 10 ms. The pieces have 64 KiB unless
stated otherwise. Each median is from 30 interleaved runs.

| Content of the cache file | Prefetch | Fetched | Boot, median |
|---|---|---:|---:|
| No server: a complete image file | | | 113.8 ms |
| Complete | | 0 | 114.2 ms |
| Empty | none | 1.8 MiB | 189.4 ms |
| Empty | 4 pieces after each read | 2.8 MiB | 168.8 ms |
| Empty | the 29 pieces of an earlier boot | 1.8 MiB | 115.8 ms |
| Empty, pieces of 1 MiB | none | 5.0 MiB | 150.1 ms |

Without the delay, the boot with an empty cache takes 118.3 ms. The latency of the store thus
dominates, and a recorded list of pieces removes nearly all of it.

Once the pieces are present, the server has no measurable effect on the disk. Random reads of 4 KiB
from the page cache of the host reach 44,546 IOPS at queue depth 1 (file: 44,389), and 172,171 at
queue depth 32 (file: 174,489). These are medians of 3 runs of 2 s with `fio` and `io_uring`.

**Limits.**

- *A snapshot or a fork waits for the unfinished reads.* It fails after 5 s, as for any other device
  that does not complete its requests. A reboot, the end of the VM and a reset by the driver drop
  these reads, because no guest waits for them any more. Otherwise, a VM would end without the writes
  of its overlays that the guest has not flushed.
- *A disk with a server cannot be added to a running VM.* The confined thread that adds the device
  also serves the clients of the VM, and must not wait for the server. Since
  [0228](0228-hotplug-of-served-disks.md), the client waits instead.

**Rejected.**

- *A cache in the overlay of the VM.* Kiln would have to order each fetched piece with concurrent
  writes of the guest to the same sectors. The overlay would also grow with every read, and with it
  each snapshot.
- *A file for each `provide` message,* as in the memory protocol. Kiln would have to copy the data,
  or to track the file of each piece. Memory has to be copied in any case, and a disk does not.
- *An existing protocol.* NBD transfers the data through a socket and has no messages without a
  request. vhost-user gives the server access to all guest memory.
