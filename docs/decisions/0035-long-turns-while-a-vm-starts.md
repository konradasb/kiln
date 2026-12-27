# 0035: Long time slices during VM startup

**Context.** With 16 VMs starting at once on two processors, Firecracker started 4% more VMs per
second than Kiln. After Kiln's per-start work was reduced (decisions 0031 and 0034), the two were on
par. The remaining overhead is spread thinly: Kiln exposes a PCI bus and a random number source to
its guest, and has a separate seccomp filter for each of five threads.

When there are more threads than processors, Linux switches between them every 3 ms or so. Each
thread then resumes to find the caches filled with other threads' data.

**Choice.**

- **All threads of a VM request 12 ms time slices for its first two seconds**, using the
  `sched_runtime` field of `sched_setattr`, which Linux has honoured since 6.12. This does not give
  them a larger share of CPU time. No client talks to a VM that is still starting, so there is
  nothing for it to be late in answering.
- **Normal time slices then apply again.** A guest that serves requests on a busy host should not
  have to wait longer to be scheduled.
- **The loader thread does this** when it has no other work left. Its seccomp filter allows it to
  change how threads are scheduled. The vCPU filter does not: a guest that took over a vCPU thread
  could request real-time priority.
- **On failure, time slices stay normal.** `/proc` may be unavailable, as it is in a jail.

**Measured**, 16 guests at once, medians of 20 runs with 95% intervals:

| | VMs per second |
|---|---:|
| Kiln, normal time slices | 15.17 (15.03 to 15.19) |
| Kiln, long time slices | 15.50 (15.44 to 15.56) |
| Firecracker | 15.29 (15.18 to 15.39) |

6 ms time slices gave half of that gain, and 25 ms and 60 ms slices gave no further gain. Long
slices for the vCPU threads alone gave a third of it.

**Costs.** We measured an unrelated thread on the same processor that woke every 2 ms while the VMs
started. At the 99th percentile it was scheduled later: 8 ms late rather than 5 ms (also 5 ms with
Firecracker). At the 90th percentile it was scheduled sooner: 0.2 ms late rather than 1.7 ms.

**Also tried, with no improvement.** Seccomp filters that look up a system call in a tree rather
than a chain, and disabling KVM halt polling.

**Update of 25 December 2026: boots in a jail.** A jail has no `/proc`, so jailed VMs had normal
time slices. `kiln serve` prepares the loader thread and the thread of the first vCPU before a
request arrives, and only these two have long time slices. Kiln now records their thread IDs and
needs no `/proc` for them. With 16 guests of 128 MiB at once on two processors, `kiln serve` started
6.79 VMs per second with long time slices and 6.74 without (medians of 33 interleaved runs, 95%
intervals 6.77 to 6.81 and 6.72 to 6.76, from the request until the guest had powered off).

- **Not chosen: a descriptor of `/proc/self/task` that is opened outside the jail.** It would cover
  all threads, but a process that is meant to see only its root directory would have a descriptor of
  the `/proc` of the host.
- **Not covered: the thread `kvm-nx-lpage-recovery`.** On x86-64, KVM starts it from the first vCPU
  thread, whose time slice it inherits. It splits huge pages in the background and hardly ever runs,
  so its time slice has no noticeable effect.
- **Not covered: restores in a jail.** A restore raises the time slices of the control thread, which
  other threads inherit, so the IDs of two threads are not sufficient.

**Update of 27 December 2026: end of the long time slices.** The loader thread has a long time slice
only until the boot files are loaded, and a snapshot ends the long time slices of all threads
([0209](0209-normal-time-slices-at-a-snapshot.md)).

**Update of 28 December 2026.** Kiln no longer changes the time slices of its threads
([0213](0213-normal-time-slices-during-a-start.md)).
