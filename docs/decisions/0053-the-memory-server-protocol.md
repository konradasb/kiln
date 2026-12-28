# 0053: Memory server protocol with the userfaultfd kept in Kiln

**Context.** The memory of a restored VM may be remote, for example in object storage. Only the
user's own program knows how to fetch it, so that program runs alongside the VM and serves memory on
request. Firecracker sends such a program its userfaultfd in a single unversioned message. After
that, neither side sends anything to the other. If the program crashes, the guest hangs
indefinitely, and a program that cannot find a page has no way to report it. Cloud Hypervisor has
nothing comparable (#8554).

**Choice.** [The protocol](../memory-server-protocol.md). Its main points:

- **Kiln keeps the userfaultfd.** Kiln requests a range of memory from the server, which replies
  with an open file and an offset. Kiln reads the data from the file and moves it into place.
  - The guest gets huge pages. Linux moves pages only within one process (`UFFDIO_MOVE` in
    `fs/userfaultfd.c`: "Do not allow cross-mm moves"), and a copy into another process produces
    small pages.
  - A compromised or buggy server can give a guest wrong data, but cannot access any of the guest's
    memory. It learns no address in Kiln's process.
  - Kiln is the side that waits, so it detects a server that has exited, stopped responding or sent
    invalid replies, and terminates the VM with a dedicated code.
  - The data is copied once, as it would be otherwise. It does not pass through the socket.
- **Files, not data.** A cache on the host's disk already has files. A server without one writes to
  a `memfd`. There is no second way to send data, so there is no second way to get it wrong.
- **Offsets, not addresses.** They are offsets into the `memory` file of a snapshot. A server that
  stores that file in chunks finds a chunk with one division, and does not need to know where the
  guest has gaps.
- **JSON in packets.** `SOCK_SEQPACKET` preserves message boundaries and keeps files attached to
  their message. A server can be written in an afternoon, in any language, and its messages are
  human-readable. They contain only offsets, and few of them, as a piece is 2 MiB.
- **A window of 64, with `taken`.** The server knows when it may reuse a buffer, and the amount of
  data queued in Kiln is bounded. Kiln reads everything that has arrived before it copies, and first
  copies the data that is being waited for. Prefetching therefore delays the guest by no more than
  one piece.
- **`soon` conveys what is known about the working set.** The server decides what to do with this
  hint, since it knows what data it has at hand.
- **`zeros` ends the withholding of a range**, which then becomes fresh memory, like that of any new
  guest. A range smaller than a huge page is filled with zero pages instead. So is every range after
  the first 4096, because Linux keeps a list of the withheld ranges, which must not grow without
  bound.
- **A page is either missing or present**, and Kiln tracks which ranges are missing. A server may
  therefore provide any pages in any order, more than once, and unprompted.

**Measured**, to determine whether the round trip matters: a request, and a reply carrying a file,
between two processes on the lab host, with JSON of the real size but without parsing it, 4000 times
in each of three runs.

| | Median | 99th percentile |
|---|---:|---:|
| Request and reply | 0.10 ms | 0.15 ms |
| Reading 2 MiB from a `memfd` into fresh memory | 0.86 ms | 1.3 ms |

A server that holds the userfaultfd also has to be woken, so the difference is less than the 0.10
ms. In return, one reply carries 2 MiB, which today costs a server for Firecracker 32 faults of 64
KiB if the guest uses all of it.

A full `kiln snapshot restore` on the lab host, of a guest with 512 MiB of which 49 MiB contain
data, 20 alternating runs of each, with everything in the page cache. The server is the
`serve_memory_file` example, which provides whole pieces.

| | Median | Range |
|---|---:|---:|
| Lazy, from the file | 13.2 ms | 12.8 to 14.7 |
| Lazy, from the server | 13.4 ms | 12.9 to 17.8 |
| Eager, from the file | 35.5 ms | 35.1 to 41.9 |
| Eager, from the server | 204 ms | 202 to 225 |

The last case copies 512 MiB, since this server never sends `zeros`. Kiln finds the holes in a file
itself, but cannot do so in a server's file, because the server's next reply may refer to a
different file. A server that knows which ranges are zero should therefore say so.

**Rejected.**

- *Sending the userfaultfd*, as Firecracker does, for the reasons above.
- *Memory shared with the server* (Firecracker's `SharedMemfd`). The server could write to a running
  guest at any time, and a VM with memory in a `memfd` starts more slowly
  ([0028](0028-private-guest-memory.md)).
- *HTTP over the socket.* It gives a server no way to send unrequested data, and files do not belong
  to a request.
- *A binary format.* It would save a few microseconds out of a millisecond.
- *Continuing after a server restart.* The new server would have to know what the old one had
  provided. This can be added later in a new protocol version. Version 2 now supports it
  ([0229](0229-memory-server-restarts.md)).

**Limits.** The protocol works only within one host, as files cannot be passed to another host. A
remote server needs a small local server, which is what a cache is.
