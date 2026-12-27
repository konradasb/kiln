# 0210: Stolen time after a pause

**Context.** The clocks of a restored guest advance to the current time
([0055](0055-what-time-it-is-after-a-restore.md)). Rarely, a guest stopped answering after such a
restore. A test that restores a snapshot with an age of 30 days caught four such guests in several
thousand runs on an AWS `m7i.metal-24xl`. The kernel log in the memory of a hanging guest (Linux
6.18) showed the cause:

- Linux attributes the time that passes between two clock ticks to the running task. After the
  restore, this is a month.
- The scheduler multiplies the lead of a task by the weight of the waiting ones. With a waiting task
  of the highest priority (niceness -20), the product exceeds 64 bits after about 29 hours. Worker
  threads of the kernel have this priority.
- The scheduler then found no task that was allowed to run, and accessed a null pointer while it
  held the lock of its run queue. All vCPUs waited for this lock.

A pause of the same length has the same effect, because the clocks of an x86-64 guest continue
during a pause.

**Choice.**

- **Kiln reports the missed time as stolen time** (`MSR_KVM_STEAL_TIME`). The guest provides a
  record in its memory for each vCPU, and the scheduler does not attribute the time in it to any
  task. KVM uses the same record for the time that a vCPU waits for a CPU of the host. Kiln adds the
  length of the gap before the vCPUs run.
- **Only a gap of at least one second is reported.** After a pause, Kiln has to ask each vCPU for
  the address of its record, and a short pause must stay short. A restore finds the addresses in the
  snapshot.
- **A snapshot contains the length of the pause before it** (`paused_ns` in the clocks), if it was
  at least one second. Otherwise, the restored guest would not learn of it.
- **An invalid address is ignored.** The guest selects the address, so Kiln writes only within the
  memory of the guest.

**Evidence.** A test keeps three vCPUs busy with tasks of normal and of the highest priority, and
restores the guest five times from snapshots that appear to be a month old. Without stolen time, the
guest stopped answering. With it, the guest continues, and its kernel reports no problem.

**Rejected.**

- *A limit for the jump of the clocks*, as on aarch64 ([0116](0116-aarch64-restore.md)). The wall
  clock would be wrong until something in the guest sets it.
- *Several small jumps.* The guest would have to run between them, for each day of the gap.

**Known limits.**

- The guest needs `CONFIG_PARAVIRT_TIME_ACCOUNTING`, and must not disable stolen time with
  `no-steal-acc`. Other guests can use `--clock continue` for old snapshots.
- Tools such as `top` show the gap as stolen time (`st`).
