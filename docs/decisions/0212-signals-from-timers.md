# 0212: Signals to vCPUs from timers

**Context.** The control thread interrupts a vCPU with a signal
([0011](0011-interrupting-vcpus.md)). It sent the signal with `tkill`, whose only argument for the
destination is a thread ID. A compromised VM process without a jail could therefore send signals to
every process of its user.

A filter that compares the process ID of `tgkill` with its own is not sufficient. A forked VM
inherits the filter of its parent ([0059](0059-only-forkable-vms-may-fork.md)), but has
another process ID.

**Choice.** Each vCPU thread creates a POSIX timer that sends the signal to this thread
(`SIGEV_THREAD_ID`). To interrupt the vCPU, the control thread arms the timer with an expiry of 1
ns. No filter allows `tkill`, `tgkill` or `kill`.

- **The kernel limits the destination.** `timer_create` accepts only a thread of the calling
  process. A forked process does not inherit timers, and creates its own.
- **The signal arrives shortly after the call**, and not before it returns. This has no effect on a
  pause, which waits for the response of the vCPU thread.
- **The timer must exist until the vCPU has stopped.** Its deletion cancels a signal that has not
  arrived yet.

**Measured** on an Intel Pentium J5040 server, from the API request until the response, with a guest
with two vCPUs: a pause took 300 µs with timers and 320 µs with `tkill`. These are medians of 2000
pauses in 40 interleaved batches. The medians of the batches ranged from about 230 to 850 µs with
both, so the difference is not significant.

**Rejected.**

- *`tgkill` with a list of permitted process IDs.* The ID of a child is unknown when the parent
  installs the filter.
- *Landlock rules for signals (`LANDLOCK_SCOPE_SIGNAL`).* They require Linux 6.12, and older kernels
  would ignore them.
- *`pidfd_send_signal`.* It accepts a descriptor of every process, and with `PIDFD_SELF_THREAD` only
  the calling thread.
