# 0206: No machine outliner on aarch64

**Context.** Most code of Kiln is built at level `z`
([decision 0045](0045-a-small-program.md)). At this level, LLVM runs a pass on aarch64 that it does
not run on x86-64: the machine outliner moves repeated instruction sequences to shared functions.
On Graviton3, Kiln was slower than Cloud Hypervisor in the API call `create`, and slower than
Firecracker in `pause`. A profile of `create` showed 0.4 instructions per cycle, and functions of
the outliner among those with the most cycles. Code that runs once for a request is not in the
caches of the CPU, and every call of a shared function may load another cache line.

**Choice.** `.cargo/config.toml` disables the machine outliner for the static aarch64 target. The
other optimisations of level `z` remain.

**Measured** with `kiln-bench` on Graviton3 (c7g.metal, constant clock, 30 runs of each build in
blocks of 10, medians with 95% intervals):

| Metric | With outliner | **Without** | All code at level 3 |
|---|---:|---:|---:|
| `create` | 0.246 ms (0.244 to 0.250) | 0.218 ms (0.216 to 0.221) | 0.211 ms (0.210 to 0.213) |
| `boot` | 0.791 ms (0.780 to 0.804) | 0.739 ms (0.728 to 0.742) | 0.712 ms (0.709 to 0.714) |
| `pause` | 0.128 ms (0.126 to 0.129) | 0.100 ms (0.099 to 0.101) | 0.089 ms (0.088 to 0.091) |
| `resume` | 0.054 ms (0.053 to 0.055) | 0.049 ms (0.046 to 0.050) | 0.045 ms (0.044 to 0.047) |
| Program size | 7.87 MB | 8.04 MB | 11.05 MB |

In the same series, `pause` took 0.117 ms (0.108 to 0.120) with Firecracker, and `create` 0.199 ms
(0.198 to 0.202) with Cloud Hypervisor.

**Rejected.**

- *All code at level 3.* The program would be 40% larger, for 0.01 ms in each call.
- *Another lock for the allocator.* The lock functions of musl took 7% of the cycles in the profile,
  but `create` took equally long with a lock of one atomic operation (0.216 against 0.218 ms, with
  overlapping intervals).
