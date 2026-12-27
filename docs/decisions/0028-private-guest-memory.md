# 0028: Private, huge-page-backed guest memory by default

**Context.** With RAM in a memfd, a guest booted in 231 ms on the lab host, compared with 116 ms
under Firecracker. Page faults caused most of the difference. The host backs private memory with
huge pages (`THP enabled=always`), but not a memfd (`shmem_enabled=never`, the Linux default). As a
result, every 4 KiB page that the guest touched stopped its vCPU.

**Choice.**

- RAM is private anonymous memory with `MADV_HUGEPAGE`, aligned to 2 MiB both in the guest and in
  Kiln, so that a host huge page is also a huge page in the guest's page tables. This reduced the
  boot time to 130 ms.
- RAM will be a memfd only when another party must map it: a vhost-user back end, or a fork that
  shares pages. `kiln-memory` has both kinds, and the spec will select one.
- **Zeros are not written.** Kiln scans an image for zeros in 64 KiB blocks and skips the zero
  blocks, because fresh memory is already zeroed. Of the lab kernel's 42 MB, 19 MB are zero.
- **One thread loads the images while other threads build the machine.** On this host, the copy is
  bound by memory bandwidth, so adding copy threads gains nothing.
- **The same thread then pre-faults the memory that Linux uses first**: the rest of the kernel
  image, the 20 MiB after it, and the end of RAM. The host clears those pages while the guest runs.
  Previously, it cleared them one at a time while the vCPU waited, at 0.4 ms each. This cut 3.5 ms
  from the boot.

**Costs.** Apart from the kernel image, at most an eighth of RAM is touched early. Linux uses those
pages anyway, but another kernel might not. A guest that touches one byte of a huge page is backed
by the whole page, which free page reporting must then give back.

**Slower alternatives.** Mapping the kernel file copy-on-write, instead of copying it, makes startup
14 ms shorter and the boot 66 ms longer, because the guest then takes a fault for each 4 KiB page.
`MADV_POPULATE_WRITE` holds the address space lock while it clears pages, and the main thread waits
9 ms to create its vCPU threads. The thread therefore first touches the first byte of each huge
page, using an atomic exchange of zero for zero. Only then does it ask the host to populate whatever
is still missing in that page, which is almost always nothing. Touching every 4 KiB page instead
took 5% of the CPU time of a start.

**Remeasurement.** These figures were taken once everything else was in place. They are medians of
24 boots, 18 starts and 6 density runs, with the configurations interleaved:

| Guest memory | VMM startup | Cold boot | Idle 128 MiB guests in 1 GiB |
|---|---:|---:|---:|
| Private, huge pages | 9.2 ms | 112.4 ms | 14.6 |
| Private, 4 KiB pages | 8.4 ms | 163.6 ms | 15.9 |
| memfd, shared | 28.0 ms | 168.0 ms | 14.9 |
| memfd, mapped as private | 59.2 ms | 198.6 ms | 7.5 |

Huge pages remain the default. Small pages fit 9% more idle guests into the same memory. Users who
run many mostly idle guests may want that, so the page size is a setting ([0138](0138-huge-pages-and-prefaulting.md)). A memfd cannot
be withheld from the guest while its images are loaded (decision 0031), because Linux moves only
private pages. When a memfd is mapped as private, every written page exists twice.
