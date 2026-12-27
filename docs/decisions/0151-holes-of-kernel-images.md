# 0151: Holes of sparse kernel images

**Context.** With 16 VMs starting at once on two CPUs, Kiln and Firecracker started the same number
of VMs per second (14.94 and 15.02, medians of 30 runs with overlapping intervals). Such a start is
limited by CPU time and memory bandwidth, about 134 ms of CPU time per VM. A profile of all kernel
and user symbols showed one cost that only Kiln has: the search for zeros in the kernel image.

Half of the 48 MiB `vmlinux` of the lab consists of zeros. Kiln skips `.bss` without a read, because
the section table identifies it ([0031](0031-start-before-all-is-loaded.md)). About 12 MiB of zeros
remain in `.data` (metadata of the `printk` buffer) and in `.init.scratch` (a work area for memory
encryption). Kiln read them in every start, only to confirm that they are zeros. This took about 11
of 400 million CPU cycles.

**Choice.**

- **The loader asks the file system for the holes of an image** (`SEEK_HOLE` and `SEEK_DATA`). A
  hole is guaranteed to contain zeros, and is found without a read.
- **Memory of a hole is treated as if no image existed there.** It is neither withheld nor loaded.
  The guest gets new memory at its first access, without a detour through the loader.
- **No memory is allocated in advance for a hole.** Kiln touches the memory that Linux uses early
  while the guest boots, but the guest uses only a part of the holes. The first version of this
  decision touched them all, which cost 4 MiB for each guest: 13.6 instead of 14.8 idle guests of
  128 MiB fitted in 1 GiB (medians of 6 and 8 runs), and Firecracker fitted 14.0. The boot time and
  the launch rate are not measurably different.
- **Holes of less than 64 KiB are copied like data.** They would divide an image into many small
  parts.
- **The guest kernels of the lab and of the releases are sparse files.** Their content is unchanged.
  All VMMs in the benchmarks boot from the same sparse file.
- **Kiln never changes a kernel file.** The documentation recommends `fallocate --dig-holes` for the
  user's own kernels. A dense file works as before.

**Measured** on the lab host (Intel Pentium J5040, Linux 6.12) with the sparse kernel, medians of
interleaved runs:

| | Before | With holes skipped | Firecracker 1.19.0 |
|---|---:|---:|---:|
| 16 guests of 128 MiB at once, 20 runs | 14.91 VMs/s | **15.30 VMs/s** | 14.76 VMs/s |
| CPU cycles of the host per VM, without the guest | 141.0 million | 129.8 million | 142.4 million |
| Boot of one guest with 512 MiB, 40 runs | 116.9 ms (116.7 to 117.7) | **114.2 ms** (113.7 to 114.6) | — |
| Start of the VMM, 40 runs | 6.5 ms (6.2 to 7.0) | 6.9 ms (6.0 to 7.5) | — |

The benchmark harness confirmed the result with 30 interleaved runs per VMM on 25 December 2026
(medians with 95% intervals, one guest with 512 MiB for the cold boot). During the concurrent
launches, other work used 6% of the host at the start and 22% at the end.

| | Kiln | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---:|---:|---:|
| Concurrent launch in VMs/s | **15.36** (15.29 to 15.41) | 14.93 (14.86 to 15.01) | 12.50 (12.48 to 12.54) |
| Cold boot in ms | **112.5** (112.1 to 114.3) | 119.4 (117.4 to 119.9) | 147.5 (144.5 to 157.7) |

The samples are in [`2026-12-25-sparse-kernel.json`](../benchmarks/2026-12-25-sparse-kernel.json).

**Rejected.**

- *Samples instead of a complete search.* This was equally fast (15.24 VMs/s), but a guest could
  start with zeros in place of data.
- *A cache of the zero regions of each kernel file.* It would need a place for persistent state, and
  a reliable way to detect changed files.
- *A search at idle priority.* It would help only for the pieces that the guest does not access. An
  unprivileged thread also cannot leave `SCHED_IDLE` again when a snapshot waits for it.
- *Fewer VM exits.* A boot has about 550 exits to user space, and Firecracker 185. Coalesced writes
  (`KVM_REGISTER_COALESCED_MMIO`) for the I/O APIC and the port 0xcf8, and `pci=noearly`, removed up
  to 165 of them. The launch rate did not change measurably (14.90 instead of 14.92 VMs/s, 18 runs).
- *A mapping of the kernel file instead of a copy.* The guest modifies 3,087 of the 4,626 pages of
  its first segment during the boot, so most pages would be copied in any case.

**Costs.** The benefit depends on the kernel file. Copies with `cp`, `rsync --sparse` and
`tar --sparse` preserve holes. A copy with `scp` does not.
