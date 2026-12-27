# 0090: Read-only pages in incremental snapshots

**Context.** KVM's dirty log also includes some pages that the guest has only read
([0054](0054-incremental-snapshots.md)). When a guest reads a page for the first time and the host
page is writable, KVM maps it writable for the guest immediately and logs it as dirty. The host can
track writes exactly with a userfaultfd that write-protects pages and lets every write through,
using `PAGEMAP_SCAN` to list the written pages (Linux 6.7). A prototype used this in place of KVM's
dirty log.

**Choice.** Kiln keeps KVM's dirty log. The prototype makes one snapshot smaller in some cases, but
makes every tracked guest slower after each snapshot.

**Measured** on an Intel Pentium J5040 server on 23 December 2026, with scripts rather than
`kiln-bench`. The guest has 768 MiB and reads a 40 MiB file in a tmpfs between two snapshots. The
table shows the size of the incremental snapshot taken after the read, as the median of three:

| Guest | KVM's dirty log | Prototype |
|---|---:|---:|
| Booted, not restored | 1.8 MiB | 1.8 MiB |
| Restored, memory loaded on demand | 2.0 MiB | 2.0 MiB |
| Restored, all memory preloaded | 45.9 MiB | 2.0 MiB |
| Restored from a memory server, loaded on demand | 45.9 MiB | 45.9 MiB |
| Restored from a memory server, all memory preloaded | 45.9 MiB | 2.0 MiB |

In all five cases, the next snapshot, taken after the file was read again, is 1.8 MiB with either
method. The excess pages therefore appear only in the first snapshot after a restore.

Time for the guest to rewrite 200 MiB, as reported by `dd` inside the guest:

| | KVM's dirty log | Prototype |
|---|---:|---:|
| First write after a snapshot, 16 runs | 189 ms | 300 ms |
| Subsequent writes, 64 runs | 53 ms | 53 ms |

The difference is 2 µs per page: both the host and KVM have to be told that the page may be written.

**Rejected.**

- *Using the prototype only after a restore that preloads all memory.* It would pay off in that
  case, once per restore. It takes about 250 lines, including `unsafe` code and a second way of
  tracking changed pages, for a mode that is not the default.
- *The same for a memory server.* Memory can be registered with only one userfaultfd, which in this
  case waits for missing pages. A page that is moved into place counts as written, so each page
  would have to be write-protected afterwards.

**What would change this.** A user who restores from a memory server, immediately snapshots the
guest again and cares about the snapshot size.
