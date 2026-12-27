# 0157: Huge pages of clones

**Context.** After a fork, the memory that a clone writes to consists of pages of 4 KiB. Random
accesses to much memory are 10 to 13 % slower than in the parent
([0119](0119-small-pages-after-a-lazy-restore.md)). Linux can convert such memory back to huge pages
in the background, with its thread `khugepaged`. The question was whether Kiln has to do this
itself.

**Measured** with a guest with 512 MiB. The guest writes 200 MiB before the fork, and one clone
writes the same 200 MiB again after it:

- **With the default settings, Linux is too slow.** `khugepaged` scans 16 MiB every 10 s, for all
  processes of the host together. On an Intel Pentium J5040 server (Linux 6.12), the clone still had
  26 MiB of huge pages after 15 minutes. Its parent had 230 MiB.
- **With a faster scan, Linux converts the clone within 3 s.** The scan covered 256 MiB each second.
  This was measured in a Linux 6.12 VM on an Apple M4, once for each setting:

| `max_ptes_shared` | Huge pages of the clone, before and after | CPU time of `khugepaged` | Private memory of an idle clone |
|---|---:|---:|---:|
| 256, the default | 14 and 222 MiB | 490 ms | 2 MiB |
| 0 | 14 and 212 MiB | 350 ms | 0 MiB |

**Choice.** Kiln does not convert memory. [The memory guide](../memory.md#huge-pages-of-clones)
gives the settings of the host. `max_ptes_shared = 0` excludes every piece of 2 MiB that still
shares a page with another VM, so the conversion does not cost density.

**Rejected.**

- *`madvise(MADV_COLLAPSE)` in the process of the clone.* It ignores `max_ptes_shared`, so a clone
  that has written one page of a piece would get a private copy of all 2 MiB. The clone cannot
  exclude such pieces: its seccomp filter forbids `openat`, and thus access to its page table.
- *Conversion after a lazy restore.* `khugepaged` does not convert the private pages of a file
  mapping. `eager` restores have huge pages from the start.

**Consequence.** The settings apply to all processes of the host. An administrator has to choose
them, and `kiln doctor` does not report them, because most guests do not benefit.
