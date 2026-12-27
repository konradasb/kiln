# 0213: Normal time slices during a start

**Context.** The threads of a VM requested time slices of 12 ms for the first two seconds
([0035](0035-long-turns-while-a-vm-starts.md)). The loader thread restored the normal time slices of
all threads, for which its seccomp filter allowed `sched_setattr` with every thread ID. A
compromised VM process without a jail could therefore change the scheduling of all processes of its
user.

**Choice.** The threads keep the default time slices of the host, and no filter allows
`sched_setattr` or `sched_getattr`.

**Measured** with `cargo xtask bench`, metric `launch-rate` (16 guests of 128 MiB at once, two CPUs
for the VMs), on an Intel Pentium J5040 server with Linux 6.12. Medians of 30 runs in six
interleaved series, with 95% intervals:

| | VMs per second |
|---|---:|
| Time slices of 12 ms | 15.64 (15.59 to 15.67) |
| Normal time slices | 15.42 (15.31 to 15.50) |

The loss is 1.4% on this server. On an AWS `m7i.metal-24xl`, normal time slices were 1.0% faster
([0209](0209-normal-time-slices-at-a-snapshot.md)).

**Rejected.**

- *A filter that allows only thread ID 0, the calling thread.* Each thread would have to restore its
  own time slice. A vCPU thread rarely returns to the VMM, and its filter would have to allow a
  system call that can also request real-time priority.
- *Long time slices without an end.* A thread with a long time slice delays the I/O threads of a
  running guest ([0209](0209-normal-time-slices-at-a-snapshot.md)).
