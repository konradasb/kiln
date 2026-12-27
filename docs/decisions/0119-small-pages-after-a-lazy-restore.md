# 0119: Small pages after a lazy restore

**Context.** A lazily restored VM maps the snapshot files as guest memory
([0069](0069-a-snapshot-is-mapped-as-memory.md)). Such memory consists of pages of 4 KiB for as long
as the VM runs. The memory of a booted VM consists mostly of huge pages of 2 MiB. Small pages cost
more TLB misses, and each TLB miss of a guest walks two page tables. The size of this effect was
unknown.

**Measured** on an Intel Pentium J5040 with Linux 6.12, with one VM with one vCPU and 512 MiB of
memory at a time. A program in the guest repeats four operations on about 230 MiB of memory with
huge pages in the guest. The program runs before the snapshot, and continues in the restored VM. The
values are medians of 5 rounds that start after the program has written all its memory again. Before
the snapshot, they are medians of 14 rounds. The times of a repetition of the whole experiment
differ by less than 1.5 %.

| Time per element | Booted | `eager` | `lazy` | Child of a fork |
|---|---:|---:|---:|---:|
| Dependent random reads and writes in 128 MiB | 162.6 ns | 162.8 ns | 180.3 ns (+11 %) | 179.2 ns (+10 %) |
| Updates of a hash map with 1.7 million entries | 243.5 ns | 243.8 ns | 276.9 ns (+14 %) | 275.0 ns (+13 %) |
| Sequential reads and writes of 128 MiB | 1.99 ns | 1.98 ns | 2.02 ns (+2 %) | 2.03 ns (+2 %) |
| Sort of 16 MiB | 40.1 ns | 40.3 ns | 40.2 ns (+0 %) | 40.1 ns (+0 %) |
| Memory of the VM process in huge pages | 236 MiB | 232 MiB | 0 MiB | 30 MiB |

With random accesses to 256 MiB, `lazy` takes 24 % longer than `eager` with huge pages in the guest
(202.6 ns compared with 163.3 ns), and 27 % longer with small pages in the guest (262.8 ns compared
with 206.6 ns).

**Choice.**

- **`lazy` stays the default, and Kiln does not convert small pages.** Only programs with random
  accesses to much more memory than the cache holds are slower. Such a program makes up for the
  slower start of an `eager` restore only if it runs for a long time.
- **`eager` is the documented choice for these guests.** It restores the speed of a booted VM
  completely.
- **Forks have no equivalent of `eager`.** The host can convert their written memory instead
  ([0157](0157-huge-pages-of-clones.md)).

**Rejected for now.**

- *`madvise(MADV_COLLAPSE)` on a lazily restored VM.* Linux collapses only anonymous memory and the
  page cache of files. It does not collapse the private pages of a file mapping.
- *Moving written pieces into anonymous huge pages in the background.* The VM must be paused while a
  piece is copied and the mapping is replaced, because userfaultfd cannot block writes to a private
  file mapping. A piece that is not completely written would also lose the memory that it shares
  with other VMs.
