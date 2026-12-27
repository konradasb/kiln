# 0107: Live memory copy for snapshots

**Context.** Since [0106](0106-disk-copy-during-guest-execution.md), a VM is paused for a snapshot
only while its memory is copied. This still took 200 ms for a guest with 256 MiB, and it
grows with the memory. A fork pauses its VM for about 5 ms, whatever the size of the memory.

**Choice.**

- **The memory is copied while the guest runs** (pre-copy, as in live migration). The write log is
  on from before the first pass: KVM logs the pages that the guest writes, and Kiln logs those that
  its devices write ([0054](0054-incremental-snapshots.md)). The next pass copies the pages that
  were written during the pass before it.
- **The VM is paused for the last pass**, which starts in one of these cases:
  - at most 1 MiB is left;
  - a pass has more than half as much left to copy as the pass before it copied, because the guest
    writes too fast;
  - five passes have been made.
- **The snapshot is of the moment of the pause**, which is after the request and before the
  response. A guest that shuts down or reboots before that moment is not saved, and the request
  fails with `KILN-E0504`.
- **The write log is switched off again**, unless the VM has `memory.track_changes`. This happens
  after the guest has resumed, because it takes several milliseconds
  ([0178](0178-direct-transfer-of-migrated-memory.md)).
- **An incremental snapshot works the same way**, starting with the pages that have changed since
  its parent. If these are at most 1 MiB, the VM is paused at once.
- **A paused VM and a snapshot stream have no live copy.** Nothing changes the memory of a paused
  VM. The parts of a stream have a fixed order, so a page cannot be sent twice.

**Rejected.**

- *A forked process that writes the memory (copy-on-write).* It needs memory that a child process
  can inherit, and a process that may fork, which a confined VM process may do only if it is
  forkable. The host would need memory for each page that the guest writes meanwhile.
- *Write protection with userfaultfd.* KVM accesses the memory on behalf of the guest, and only a
  privileged process may handle page faults of the kernel.

Both save the state at the moment of the request, but pre-copy works for every VM. Live migration
needs the same mechanism.

**Measured** on the lab host with files on its SATA disk (ext4), by a script, in the same way as in
0106. The guests have 256 MiB of memory. Both versions ran alternately, 30 runs each. The 95%
interval of the median is in parentheses.

| | Pause before | Pause now | Longest pause before | Longest pause now |
|---|---:|---:|---:|---:|
| Full, with 100 MiB of disk data | 210 ms (206 to 217) | 5.6 ms (5.2 to 6.1) | 2,779 ms | 10 ms |
| Full, while the guest writes 60 MB to a file in memory again and again | 188 ms (185 to 203) | 8.7 ms (8.0 to 9.6) | 219 ms | 14 ms |
| Incremental, with 4 MiB written to disk since the parent | 18.8 ms (18.5 to 20.5) | 5.2 ms (4.8 to 5.4) | 59 ms | 8.4 ms |

The longest pauses are probably those in which Linux held up a process that wrote to files faster
than the disk. Such a wait now happens while the guest runs.

The whole snapshot takes longer in two cases: 300 ms instead of 233 ms for the busy guest, and 83 ms
instead of 71 ms for the incremental snapshot. For the full snapshot with disk data, 739 ms before
and now show no difference.

In the benchmark harness, a guest that has written 200 MiB of random data is without an answer for
9.2 ms (8.9 to 11.7), with Firecracker for 2,462 ms and with Cloud Hypervisor for 361 ms
([benchmarks](../BENCHMARKS.md)).

**Evidence.** A guest replaces files in memory and checks them against their checksums, without a
break. The test restores full and incremental snapshots of it, some after a cancelled one, and all
files are correct. If the pages of the last pass are left out, the test fails.

**Known limits.**

- A guest that writes more memory than the host can copy is paused for as long as before.
- The guest is slower during the copy: its first write to each page after a pass goes through KVM.
  0054 has numbers.
