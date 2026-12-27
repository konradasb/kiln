# 0031: Early guest start during image loading

**Context.** VMM startup took 19.4 ms on the lab host, most of it spent copying the kernel. Creating
the machine itself takes about 5 ms.

**Choice.**

- **Image memory is withheld** with userfaultfd while a loader thread fills it in 2 MiB chunks. The
  guest starts as soon as the machine is created. A vCPU that touches a chunk before it is loaded
  blocks, and that chunk is loaded next.
- **Chunks are moved into place, not copied** (`UFFDIO_MOVE`), from a staging area where they are
  assembled. This is the only way to provide a huge page as a single unit, and it requires
  Linux 6.8. A move takes 14 µs.
- **Zeros within a chunk are provided too.** Leaving them for the guest to fault in as fresh memory
  looks cheaper. However, if the guest reads there first, Linux maps its huge zero page, and splits
  it into small pages on the first write.
- **A chunk is copied including its zeros**, unless a quick check shows that it contains nothing
  else. The whole chunk is provided anyway, and checking each 64 KiB for zeros took 1000 system
  calls for one kernel.
- **All-zero chunks that the guest has not requested are skipped.** Chunks that appear to be all
  zeros are loaded last. If the guest has not touched one by then, Kiln reads it to confirm, and
  provides nothing. The guest gets fresh memory there, if it ever accesses it. This saves the lab's
  guest 4 MiB, and saves the host the work of clearing those pages.
- **Padding in ELF files is not read.** `.bss` occupies space in the file if its segment continues
  past it: 5 MB of zeros in the lab's kernel. The section header table identifies it (`NOBITS`).
  Without a section header table, Kiln reads the zeros.
- **Everything below 2 MiB is loaded before the guest starts**, because Kiln's own tables are there.
- **Overlapping ELF segments are rejected.** Which segment won would depend on the chunks.
- **The loader thread has its own filter.** It can read open files and move pages.
- **If the host does not permit this, everything is loaded before the guest starts**, as before. An
  unprivileged process is not permitted unless `vm.unprivileged_userfaultfd` is set.
- **A file that can no longer be read terminates the VM** with KILN-E0408. The error is reported
  before any blocked waiter is released, so the guest sees zeros only momentarily at most.

**Measured**, medians of 12 runs in ms, with 95% intervals:

| | VMM startup | Cold boot |
|---|---:|---:|
| Before | 19.4 (18.7 to 19.6) | 114.9 (114.5 to 116.0) |
| Without padding | 18.1 (17.6 to 19.2) | 113.4 (112.8 to 115.2) |
| Plus early start | 10.2 (8.9 to 11.4) | 113.8 (113.3 to 114.4) |

The guest therefore starts 8 ms sooner, but **its boot does not finish sooner**. Linux touches
nearly all of its image within about 12 ms, and spends the time gained waiting for it. Boot time
would improve with faster memory, or with a kernel that needs less of its image early.

**Tried, and no better.** A second loader thread (116.1 ms), and a thread that pre-touches the memory
that Linux uses early (119.1 ms): a single thread already consumes most of this host's memory
bandwidth.

**Costs.** A new unsafe module in `kiln-memory`. A pause, a snapshot or a device that accesses a
missing chunk waits for it: at most about 20 ms for the lab's kernel, and longer for a large
initramfs or a slow disk.

**Proof.** The `kernel` fuzz target loads images both ways and compares the resulting memory. With a
planted bug, a forgotten last chunk, it failed in one of two 20 s runs.
