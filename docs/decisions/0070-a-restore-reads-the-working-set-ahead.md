# 0070: Working-set prefetch on restore

**Context.** With the snapshot mapped as memory ([0069](0069-a-snapshot-is-mapped-as-memory.md)),
the vCPU of a restored guest exits some 2,400 times before the guest answers, for about 1,300 pages.
Most of the time until the answer is spent there. The pages are nearly the same on every restore.

**Choice.** A snapshot can record which pages its guest needs first, in an optional file
`working-set` ([snapshot-format.md](../snapshot-format.md#working-set)).

- **Recording is done on request**, with `kiln snapshot record` or
  `POST /v1/vms/{vm}/working-set`, for a VM that was restored from the snapshot. Only the VM's owner
  knows when the guest has done the work that the other VMs are for. The client opens the file, as
  for a snapshot ([0050](0050-who-opens-the-files-of-a-snapshot.md)).
- **The kernel's page table shows what was used.** A page that is present was used, and a page that
  is no longer the file's page was written. On a read fault on a file page, the kernel also maps up
  to 15 surrounding pages, so the table would show several times too many. The kernel does not do
  this where a userfaultfd watches for writes. A VM without a working set therefore registers a
  userfaultfd, which protects nothing.
- **The loader maps the pages once the guest runs.** It starts with the pages that the guest will
  write, and makes copies of them. It stops as soon as it is asked for anything else. At first it
  started while the machine was being created, which
  [0071](0071-a-server-makes-ready-what-every-vm-needs.md) changed.
- **The file is a hint.** A damaged file, or one that belongs to another snapshot, is ignored with a
  warning. A restore therefore never fails because of this file, and the file needs no checksum.
- **A memory server receives the same information as `soon`**, in whole pieces.

**Rejected.**

- *Recording automatically after a set time.* Kiln would have to guess when to record, and would
  have to write into a snapshot directory that many VMs may be reading.
- *Taking the list from the unmodified page table.* In a prototype, a guest answered after 11.6 ms
  with that list, and after 9.0 ms with the exact pages.
- *Accessed bits, or `mincore`.* Accessed bits need another system interface, and `mincore` reports
  on the page cache, which all VMs share.
- *Recording a VM whose memory comes from a memory server.* Served memory is moved into the guest in
  pieces of 2 MiB, so a page that is present was not necessarily used. Exact recording would need a
  second mode, in which Kiln moves each page separately when the guest accesses it. The mode would
  need an option in the API, the commands and all SDKs, and would slow down the recorded VM. The
  result would add nothing: the pages do not depend on the source of the memory, and the host that
  took the snapshot has the files. In a test with a 256 MiB guest that read a 40 MiB file, a working
  set recorded from the files named all 52 pieces that the guest later requested from a server, and
  no others.
- *Making the vCPU wait until everything is mapped.* On a slow disk the guest would stall for memory
  that it might not need.

**Measured** on the lab host with a 512 MiB guest, in a small number of runs. The authoritative
series are in [BENCHMARKS.md](../BENCHMARKS.md).

| Median time until the guest answers | |
|---|---:|
| Kiln, with a working set, 10 runs | 11.1 ms |
| Kiln, without a working set, 12 runs | 15.5 ms |
| Kiln, without a working set and without usage tracking, 12 runs | 14.7 ms |
| Firecracker, 10 runs | 15.4 ms |
| Cloud Hypervisor, 10 runs | 17.3 ms |

The intervals of the two middle rows overlap, so usage tracking costs little or nothing.

**Known limits.**

- A jail had no `/proc`, so nothing could be recorded in a jail. [0163](0163-proc-in-the-jail.md)
  removes this limit.
- Prefetching for a guest that does something else is wasted work: the guest gets its own copies of
  the pages that it was expected to write.
- The working set must be recorded from the snapshot files, not from a memory server.
