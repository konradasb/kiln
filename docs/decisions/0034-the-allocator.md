# 0034: A heap allocator that retains freed memory

**Context.** A static binary uses the allocator of its C library. The musl allocator returns memory
to the host as soon as a group of blocks is free. As a result, starting a VM made about 130 `mmap`
and `munmap` calls, most of them on the main thread, and each new mapping had to be zeroed and
faulted in again.

**Choice.** The `kiln` binary uses `dlmalloc`, which retains freed memory for later allocations and
returns it to the host only once a large amount has accumulated. It is written in Rust, has no
dependencies besides `libc`, and is maintained alongside the Rust standard library, which uses it for
WebAssembly.

**Measured**, medians of 15 runs with 95% intervals:

| | musl | dlmalloc |
|---|---:|---:|
| VMM startup, ms | 11.1 (9.5 to 12.8) | 8.4 (8.1 to 9.0) |
| Launch throughput, VMs per second | 14.81 (14.79 to 14.89) | 15.02 (14.94 to 15.05) |
| Memory overhead per VM, MiB | 2.57 (2.56 to 2.58) | 2.83 (2.83 to 2.83) |

**Costs.** Each VM uses 0.26 MiB more, because memory allocated during startup is retained. In
addition, the musl allocator detects some heap misuse, which only unsafe code can commit. Kiln has
little unsafe code. It is confined to small modules that run under Miri where possible, and none of
it frees heap memory.
