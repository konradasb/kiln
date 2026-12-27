# 0164: Concurrent syncs of a snapshot

**Context.** An incremental snapshot consists of three files: the memory, the set of changed pages
and the state. Kiln synced them one after another, and each sync ended with a flush of the disk's
write cache. On an AWS m7i.metal-24xl host with a gp3 volume, an incremental snapshot of an idle
guest with 512 MiB took 32.5 ms, and 27.4 ms with Firecracker 1.19.0, which writes two files
(medians of 30 interleaved runs, intervals that do not overlap).

Linux combines the flushes of concurrent syncs, but `fsync` blocks its thread. The loader thread
writes the snapshot, and is confined: it can neither start a thread nor create an `io_uring`.

**Choice.** The loader syncs the changed pages with the older asynchronous I/O interface of Linux
(`io_submit` with `IOCB_CMD_FSYNC`, since Linux 4.18), and the memory with `fsync` at the same time.
The state is still written and synced last, because it makes the snapshot valid.

- **The confinement is not weaker in practice.** The interface can only read, write, sync and poll
  files that are already open. The loader can do this in any case. An `io_uring` could open files
  and sockets.
- **The queue exists only during a snapshot.** An idle VM needs no memory for it.
- **The queue is destroyed after the report of the result.** The kernel waits until no CPU uses the
  queue, for 40 ms on the lab host (median of 60). In a first version, clients waited for this too,
  and a snapshot took 72 ms.
- **A host without asynchronous I/O** or without free queues (`fs.aio-max-nr`) syncs the files one
  after another, as before.

**Measured** on the lab host (Intel Pentium J5040, Linux 6.12, SATA disk), an incremental snapshot
of an idle guest with 512 MiB, medians of 12 interleaved runs with 95% intervals:

| Kiln | Firecracker 1.19.0 |
|---:|---:|
| **29.1 ms** (28.2 to 32.7) | 39.5 ms (32.7 to 166.1) |

**Rejected.**

- *A second thread or an `io_uring` that is created before the confinement.* Every VM would pay for
  it, including those without snapshots.
- *No sync of the changed pages, because the journal contains them after the sync of the memory.*
  This is a property of ext4, not of other file systems.
- *`syncfs`.* It also writes the data of all other programs.
