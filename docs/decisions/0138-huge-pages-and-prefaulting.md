# 0138: Huge pages and prefaulting

**Context.** Guest memory consists of transparent huge pages (decision 0028). The host provides each
page at its first use. This is fast and needs no configuration, but it does not suit every operator:

- A host that is short of contiguous memory provides pages of 4 KiB instead, without notice. Guests
  then become slower.
- Hosts with many idle guests save memory with pages of 4 KiB.
- A guest with latency requirements should not wait for the allocation of a page.

**Choice.** The spec receives two settings, which a restore can override.

1. **`memory.huge_pages`** selects the pages of the host:

   | Value | Pages |
   |---|---|
   | `transparent`, the default | 2 MiB if the host has free ones, and otherwise 4 KiB |
   | `off` | 4 KiB, except for pages that the boot images were loaded into |
   | `reserved-2MiB`, `reserved-1GiB` | from the pool that the administrator has reserved (`hugetlb`) |

2. **`memory.prefault`** allocates all memory before the guest starts. Up to one thread per CPU of
   the process shares the work.
3. **Kiln reserves the pages when it creates the VM.** A shortage is therefore an error
   (`KILN-E0104`) that names the pages to add, and never a `SIGBUS` in a running VM. The VM
   keeps its reservation while it is stopped.
4. **Reserved pages stay with the VM.** The spec refuses them together with these settings:
   - `balloon`, because the guest cannot return parts of a huge page;
   - `lifecycle.forkable`, because each write after a fork needs a second reserved page;
   - `memory.max`, because the whole hotplug range would be reserved at the start.
5. **A restore into reserved or prefaulted memory reads all content first,** as with `--load eager`.
   The kernel can neither map a snapshot file nor move pages (`UFFDIO_MOVE`) into `hugetlb` memory.
   For the same reason, the boot images are loaded before the guest starts, and not in parallel.
6. **Reserved pages are zeroed in place when a VM restarts.** Before Linux 6.9, `MADV_DONTNEED`
   frees huge pages but does not restore their reservation.

**Memory zones and NUMA binding are not part of this decision.** They move to the deferred work on
NUMA, because the lab has no host with several NUMA nodes to test them. Each VM is a
process, so `numactl --membind` or the cpuset of a control group already binds a whole VM to a node.

**Measured** on an Intel Pentium J5040 with Linux 6.12, one vCPU and 1 GiB of memory. The VMs ran on
three CPUs. The pool contained 600 free pages of 2 MiB. The boot times are medians of 12 boots in
alternating order, up to the first output of the init process. The others are medians of 4 VMs. A
program in the guest writes to each page of 512 MiB, and then makes dependent random reads.

| Setting | Boot | Boot with `prefault` | First writes | Random read |
|---|---:|---:|---:|---:|
| `transparent` | 131.8 ms | 309.1 ms | 158.3 ms | 169.9 ns |
| `off` | 167.5 ms | 334.5 ms | 767.0 ms | 269.5 ns |
| `reserved-2MiB` | 125.8 ms | 235.1 ms | 115.7 ms | 168.1 ns |

The last two columns apply to a program with huge pages in the guest. With pages of 4 KiB in the
guest, the random reads take 274.4 ns, 397.8 ns and 274.8 ns. `prefault` reduces the time of the
first writes from 158.3 ms to 74.4 ms with transparent pages.

An idle guest with 256 MiB of memory uses 71.3 MiB of the host with `transparent`, 63.9 MiB with
`off` and 79.3 MiB with `reserved-2MiB` (one VM each).

The allocation of 1 GiB by several threads, as medians of 5 runs:

| Host | Pages | 1 thread | 2 threads | 3 threads |
|---|---|---:|---:|---:|
| Pentium J5040, 3 CPUs | 2 MiB | 207 ms | 169 ms | 189 ms |
| Pentium J5040, 3 CPUs | 4 KiB | 355 ms | 213 ms | 162 ms |
| Apple M4, VM with 8 CPUs | 2 MiB | 121 ms | 65 ms | 50 ms |
| Apple M4, VM with 8 CPUs | 4 KiB | 44 ms | 27 ms | 25 ms |

**Consequences.**

- `transparent` stays the default. Reserved pages gain 6.0 ms of boot time and a guarantee, but the
  administrator has to set memory aside.
- Pages that the kernel allocates on demand (`vm.nr_overcommit_hugepages`) are no substitute for a
  pool. The boot then took 262.7 ms, because the kernel has to find all pages at the start.
- `reserved-1GiB` has no automated test. A guest in such a page booted, restarted and was restored
  once, on an Apple M4 whose VM reserved the page at its boot. The Pentium J5040 had no contiguous
  GiB of free memory.
- When a VM with reserved pages is dropped, the caller waits for the thread that loads its memory.
  The next VM in the same process can then use the same pages.
- The settings are not part of the saved memory. A snapshot from a VM with reserved pages can be
  restored on a host without them.

**Rejected.**

- *`MAP_NORESERVE` for reserved pages,* as in Firecracker. A pool that is too small then ends the VM
  at some later access.
- *A fallback from reserved to transparent pages.* It would hide the missing guarantee.
- *Lazy restores into reserved pages through a page fault handler.* `UFFDIO_COPY` supports them, but
  each VM would copy the content, and share nothing with others.
