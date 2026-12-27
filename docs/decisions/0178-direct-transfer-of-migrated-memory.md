# 0178: Direct transfer of migrated memory

**Context.** The first benchmark of live migration against Cloud Hypervisor 55.0 showed that Kiln
was slower in every respect. The metric `migration` moves a 512 MiB guest that has used 200 MiB
between two processes on one host, over a Unix socket. The table has the medians of 3 runs on
an Intel Pentium J5040.

| | Kiln before | Cloud Hypervisor |
|---|---:|---:|
| Migration of a computing guest | 470 ms | 329 ms |
| Its pause | 10.5 ms | 8.2 ms |
| Migration of a guest that rewrites 64 MiB in a loop | 796 ms | 478 ms |
| Its pause | 68.8 ms | 29.9 ms |

A profile showed three causes:

- Both sides computed a CRC-32 checksum of all data, which took 30% of the CPU time of the two
  processes.
- Each page was copied from the guest memory to a buffer, and from there to the socket. The
  destination did the same in reverse.
- The source switched off the dirty log of KVM during the pause. For this call, KVM looks for pages
  that it can merge into huge pages again. It took 3.6 ms.

**Choice.**

- **The kernel copies directly between guest memory and the socket,** with `writev` and `readv` on
  the mapping of the guest memory. A page can change during the call. The dirty log then contains
  it, and the next pass sends it again.
- **The messages have no checksum.** TLS authenticates every record, and a Unix socket does not
  damage data. The lengths in the messages detect a truncated migration. A snapshot stream keeps its
  checksum, because it can be stored anywhere.
- **A message has up to 128 parts of the memory.** After the first pass, the changed pages are often
  scattered. One message and one system call transfer many of them.
- **The dirty log is switched off after the pause.** A snapshot does this when the guest runs again.
  The source of a completed migration does not do it at all.

The protocol keeps the version 1, because no release contains it.

**Result.** Medians of 30 interleaved runs on an Intel Pentium J5040 server, with 95% intervals:

| | Kiln | Cloud Hypervisor |
|---|---:|---:|
| Migration of a computing guest | **197 ms** (196–198) | 329 ms (329–330) |
| Its pause | **6.0 ms** (4.8–6.8) | 8.4 ms (8.2–8.5) |
| Migration of a guest that rewrites 64 MiB in a loop | **327 ms** (324–330) | 480 ms (477–483) |
| Its pause | **19.7 ms** (18.7–20.4) | 30.3 ms (30.0–30.6) |

**Alternatives.**

- *A checksum of the messages without the content.* It would not detect damage where most of the
  data is.
- *The transfer of a memory file descriptor,* like `memory_mode=memfds` of Cloud Hypervisor. It
  copies nothing, but works only on one host, and only if the guest was started with shared memory.

**Known limit.** The destination still spent about 4 ms of the pause, because it created the VM only
after the machine state had arrived. [0179](0179-vm-creation-before-the-migration-pause.md) removed
half of this time.
