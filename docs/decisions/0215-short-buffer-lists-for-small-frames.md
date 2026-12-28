# 0215: Short buffer lists for small frames

**Context.** In the published benchmarks of Kiln 1.0.0 on AWS Intel, Firecracker sent TCP data from
the guest to the host faster than Kiln: 42.29 Gbit/s (41.90 to 42.44) against 41.11 Gbit/s (40.99 to
41.23). The thread that serves the queues is the bottleneck in both VMMs, and both make the same
system calls: one `writev` for each frame of 64 KiB, and one `readv` for each acknowledgement of 66
bytes. On an Intel Pentium J5040, the thread of Kiln used about 110 million cycles in user space for
each GB, and that of Firecracker 48 million.

Kiln passed all prepared receive buffers to each `readv`, 44 in a trace, because the size of the
next frame is unknown. The kernel validates the whole list for each call, although an
acknowledgement fills only the first buffer.

**Choice.**

- **After 16 consecutive small frames, the link gets only the buffers of the first chain.** A small
  frame is one that fits into its first chain. If a larger frame arrives, the kernel writes its tail
  to the overflow buffer, and Kiln copies the tail to the next chains. The frame is complete, and
  the next frame gets all buffers again.
- **An indirect descriptor table is copied once.** Previously, Kiln read each descriptor of the
  table from guest memory separately.
- **The head of a transmitted frame has a reserved place in the buffer list.** Previously, each
  `writev` inserted the head and moved all other elements.
- **Written pages are recorded only if a snapshot or a migration needs them.**

**Rejected.**

- *`io_uring` for the writes to the tap device.* It saves system calls, but a VM process would need
  a ring, which gives an attacker access to more code of the host kernel
  ([0214](0214-rings-from-another-process.md)).
- *No polling of the queue during a transfer.* The throughput did not change: 13.52 Gbit/s without
  and 13.37 with polling (medians of 14 runs, Pentium J5040).

**Evidence.** AWS Intel, 30 interleaved runs for each VMM, medians with 95% intervals, in Gbit/s.
The two series ran on different instances of the same type:

| Guest to host | Kiln | Firecracker |
|---|---:|---:|
| Kiln 1.0.0 | 41.11 (40.99 to 41.23) | 42.29 (41.90 to 42.44) |
| With this change | 41.82 (41.49 to 42.00) | 41.67 (41.33 to 41.94) |

The intervals of the second series overlap, so neither VMM is faster on Intel. On AWS AMD, Kiln is
now ahead: 72.80 Gbit/s (72.38 to 73.14) against 71.59 (71.20 to 72.10). Kiln 1.0.0 sent 69.4 Gbit/s
there, and Firecracker 71.9.

On the Pentium J5040, the
thread used 120.0 instead of 130.6 million cycles in user space for each GB, and 2,097 instead of
2,128 million in the kernel (medians of 10 runs). The throughput was 13.44 instead of 13.25 Gbit/s,
with overlapping ranges.

**Consequences.** The first large frame after a series of small ones costs one more copy of up to 64
KiB.
