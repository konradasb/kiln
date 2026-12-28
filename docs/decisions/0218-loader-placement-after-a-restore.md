# 0218: Loader placement after a restore

**Context.** After a restore, the control thread wakes the loader, which reads the working set ahead
of the guest ([0070](0070-a-restore-reads-the-working-set-ahead.md)), and the first vCPU. The
control thread then sleeps. On Graviton3, the times from process start to an answer of the restored
guest formed two groups, around 3.9 and 4.35 ms, with two CPUs for the VMM.

A trace of 17 restores with the scheduler events of Linux showed the difference. Linux wakes a
thread on the CPU that it used last, if this CPU is idle at that time. In the fast group, the loader
ran on one CPU and the vCPU on the other. In the slow group, both were on one CPU, and the other was
idle. The guest then loaded most pages of its working set itself.

**Choice.** Before the control thread is confined, it restricts the loader to its own CPU with
`sched_setaffinity`. The control thread soon sleeps, so this CPU becomes idle. The loader removes
the restriction when it wakes up for its first request.

The seccomp filter of the loader allows `sched_setaffinity` only with thread ID 0, which is the
calling thread. The filter of a forkable VM allows the same, because the threads of a forked VM
inherit it. No filter allows a change of another thread, for the reason in
[0213](0213-normal-time-slices-during-a-start.md).

**Measured** with `cargo xtask bench` on an AWS `c7g.metal` host with Linux 6.12, for a guest with
512 MiB. Medians of 30 runs with 95% intervals:

| | Process start to answer | Slowest run |
|---|---:|---:|
| Without a placement | 4.32 ms (3.91 to 4.37) | 4.46 ms |
| With a placement | 3.87 ms (3.86 to 3.92) | 3.99 ms |

A restore into an idle process took 2.76 and 2.78 ms. On an Intel Pentium J5040 server, no metric
changed by more than the variation between runs.

**Rejected.**

- *A filter that allows the control thread to move the loader.* A seccomp filter for this would have
  to contain the thread ID of the loader.
- *A delay of 0.1 ms before the read-ahead.* The slow group disappeared too, but the delay costs as
  much as the placement saves: 3.96 ms (3.95 to 3.98).
- *`sched_yield` between the pieces of the read-ahead.* The two groups remained.
- *Waking the vCPU before the loader.* The two groups remained.
- *Read-ahead during the restore request.* The response took 5.9 instead of 3.8 ms on the Pentium
  server, and the guest answered no earlier.

**Costs.** A compromised loader can leave the CPUs that an administrator has chosen for the process
with `taskset`. It cannot leave those of a cpuset control group.
