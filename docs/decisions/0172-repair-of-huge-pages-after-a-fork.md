# 0172: Repair of huge pages after a fork

**Context.** A fork shares the huge pages of the guest memory between parent and child
([0058](0058-a-forked-vm-is-a-forked-process.md)). When the parent writes to one of them, Linux
splits its mapping into 512 small pages, and copies one. The small pages remain after the child has
ended. The next fork then copies up to 512 entries of the page table for each 2 MiB instead of one
entry.

A test program with 512 MiB of memory showed the cost on an Intel Pentium J5040 server (Linux 6.12,
medians of 6 rounds):

| | Time |
|---|---:|
| `fork(2)`, all memory in huge pages | 0.42 ms |
| `fork(2)`, after the parent has written to all memory while a child shared it | 20.1 ms |
| `fork(2)`, after `madvise(MADV_COLLAPSE)` for all memory | 0.42 ms |
| `madvise(MADV_COLLAPSE)` for 2 MiB | 0.98 ms |

**Choice.** The loader thread of the parent repairs the huge pages in the background.

- **Only former huge pages are repaired.** The control thread records them directly before the fork.
  A VM that has never had huge pages, for example because the host does not permit them, does not
  get any.
- **Only private memory is repaired.** All 512 pages must be in memory, and only this process may
  map them (bit 56 of `/proc/self/pagemap`). `MADV_COLLAPSE` would otherwise copy pages that a child
  still shares, or allocate pages that the guest has returned.
- **The thread checks repeatedly.** Nothing reports that a child no longer shares a page. The first
  check follows 0.1 s after the fork. The interval then doubles, up to 1 minute. The checks end when
  no recorded page is shared any more.
- **The work is limited to about a tenth of a CPU.** Linux copies 2 MiB for each repair, and page
  faults of the guest wait during this time. After each step of about 1 ms, the thread pauses for
  nine times as long. Requests to the thread, such as a snapshot, have priority.
- **No repair takes place during a fork.** The control thread first brings the loader thread to
  rest.

**Evidence.** Kiln on the J5040 server, a guest with 1 vCPU and 512 MiB that has 258 MiB in huge
pages. The guest rewrites 200 MB while a child is running. The child ends, and the VM forks again 3
s later. Times from the API request to the response, medians of 4 interleaved runs with the range of
all runs:

| | Without repair | With repair |
|---|---:|---:|
| Second fork | 23.4 ms (18.2 to 27.0) | 6.9 ms (4.6 to 7.7) |
| Memory in huge pages before the second fork | 23 MiB (22 to 24) | 218 MiB (216 to 220) |

After 8 s instead of 3 s, all 258 MiB were in huge pages again (2 runs). The first fork of a VM did
not become measurably slower: 2.39 ms (95% interval 2.00 to 3.28) without and 2.20 ms (2.09 to 2.38)
with the record of the huge pages, 8 interleaved runs.

**Limits.**

- A forked VM does not repair its own memory. Its filter does not permit it to open its page table.
- Memory that a running child still shares stays in small pages.

**Rejected.**

- *`khugepaged`.* It repairs such memory too, but scans 4,096 pages every 10 s by default, for all
  processes of the host.
- *A repair when a child ends.* The kernel removes the children of a VM process without a
  notification, and memory can also become private while a child is running, when the child writes
  to it.
- *A repair before the next fork.* It would take 0.98 ms for each 2 MiB, more than the fork itself.
