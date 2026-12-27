# 0030: Thread stacks smaller than a huge page

**Context.** Rust gives each thread a 2 MiB stack, and since Linux 6.7 a mapping of that size is
aligned to a huge page. With transparent huge pages enabled, the first use of a stack therefore
clears 2 MiB, which takes 0.4 ms on the lab host. The memory stays allocated for the lifetime of the
thread. Firecracker's overhead jumps between 2.85 and 4.83 MiB, which is consistent with the same
cause.

**Choice.** `kiln-thread` starts every VMM thread with a 512 KiB stack. The stack's guard page
separates it from other mappings, so no huge page can cover it.

**Measured**, 12 runs:

- Per-VM overhead fell from 4.44 to 2.50 MiB.
- VMM startup fell from 20.5 to 19.4 ms.
- Cold boot fell from 116.3 to 114.9 ms.
