# 0069: Memory-mapped snapshot files as guest memory

**Context.** A lazy restore withheld the guest's memory, and a thread provided it in 2 MiB pieces
([0052](0052-restored-memory-comes-when-it-is-wanted.md)). A guest needs some 25 pieces, one after
the other, before it responds. It therefore responded after 59 ms, compared with 14 ms for
Firecracker's guest. Each VM also had its own copy of every piece.

**Choice.** This changes 0052 for snapshots in files. Memory from a server is provided as before.

- **`lazy` maps the files privately.** The host reads a page when it is first accessed. Pages that
  the guests of one snapshot only read are held in the page cache once, and pages that a guest
  writes are private to it.
- **Only regions with data are mapped**, in 2 MiB pieces. The rest remains ordinary huge-page memory
  and takes no space in the page cache.
- **Each page of an incremental snapshot is mapped from the file that contains it.** If the mapping
  would switch between files more than 1024 times, or the files cannot be mapped, the memory is
  provided in pieces as before.
- **A truncated file still ends the VM** with KILN-E0505, without crashing Kiln. A thread that
  accesses a lost page receives `SIGBUS`. The handler records the loss, maps a zero page there, and
  wakes the thread that owns the VM. A vCPU receives no signal: KVM cannot enter the guest, which
  makes no further progress.
- **No zeros leave such a VM**, by the same rule as before: a device inspects everything that it is
  about to send, and then checks whether anything was lost. For that purpose, mapped memory counts
  as withheld for as long as it is mapped, and a device reads one byte of each page before sending
  it.
- **A rebooting guest gets new memory.** Discarding the pages of a mapped file would bring back the
  snapshot contents.
- **Forking such a guest needs no extra work.** The child inherits the mapping and the handler.

**Rejected.**

- *A separate mode.* Users would have to understand the page cache to choose it. `lazy` is now
  better on every measurement taken, and `eager` remains for users who want to change or remove the
  files, or to have huge pages.
- *Terminating the process on `SIGBUS`*, as Firecracker does. Its user would have to guess the
  cause.
- *Blocking the handler until the VM has ended.* This would guarantee that no other vCPU sees the
  zero page. However, the faulting thread may be the one that a pause is waiting for. The other
  vCPUs can see the zero page for the few milliseconds until the VM ends, and none of it gets out.
- *A handler that takes a lock or queries a map to find its VM.* It may have interrupted the holder
  of the lock. A table of 64 ranges made of atomics is enough: a VM has two.

**Measured** on the lab host with a 512 MiB guest. These are small samples, sufficient for making
the decision. The next series for [BENCHMARKS.md](../BENCHMARKS.md) will follow once restore does
readahead.

| Median | Before | Mapped | Firecracker | Cloud Hypervisor |
|---|---:|---:|---:|---:|
| Restore to running, 8 runs | 10.2 ms (30 runs) | 8.3 ms | 6.4 ms | 10.5 ms |
| Restore to first response, 8 runs | 59.1 ms (30 runs) | 14.5 ms | 12.2 ms | 20.0 ms |
| Memory per guest with 10 guests, 3 runs | 69.7 MiB | 2.7 MiB | 8.0 MiB | 7.0 MiB |

**Known limits.**

- Mapped memory consists of small pages for as long as the VM runs. A guest with a large working set
  that runs for hours is better off with `eager`.
  [0119](0119-small-pages-after-a-lazy-restore.md) contains measurements.
- If the file is truncated and the kernel is the first to find out, while writing data read from a
  disk to such a page, the guest sees an I/O error before the VM ends.
- As before, the files must not be changed while such a VM runs, but deleting them is safe.
