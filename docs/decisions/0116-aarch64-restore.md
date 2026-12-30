# 0116: Time and interrupts of a restored aarch64 guest

**Context.** A restored guest has the correct time by default
([decision 0055](0055-what-time-it-is-after-a-restore.md)): its clocks advance by the time since the
snapshot. On x86-64, KVM notifies the guest of the gap. On aarch64, KVM has no notification, and
the only clock is the counter of the processor. Two parts of Linux then fail:

- **The watchdogs.** Linux reports a soft lockup if a CPU makes no progress for 20 s, and an RCU
  stall after 21 s. A kernel that is configured to panic on a lockup would crash.
- **The scheduler clock.** `cyc_to_ns` in `kernel/time/sched_clock.c` multiplies the elapsed ticks
  without an overflow check. The clock is updated every 4,398 s, and overflows after twice this
  time. A guest whose counter advanced by 30 days showed the time 5,952 s in its log. In one
  run, it no longer responded.

A long pause of a VM has the same effect, because the counter of the host continues.

**Choice.**

1. **The counter of an aarch64 guest advances by at most 10 s at once,** after a restore and after a
   pause. This is half the limit of the watchdogs. A shorter gap passes completely, so the wall
   clock remains correct after a fork or a fast restore. After a longer gap, the wall clock is
   behind by the rest until the guest sets it, for example from the real-time clock, which always
   has the time of the host. *Update:* a pause before a snapshot and the time until its restore are
   one gap. Previously, they were limited separately, so a guest could advance by 20 s at once. The
   length of a pause is measured with the counter itself, because the monotonic clock of the host
   can differ from it by more than 10 s after a pause of some days.
2. **The guest agent corrects the wall clock after a longer gap.** It compares the uptime every 5 s.
   A jump of 10 s ends the sleep between two comparisons immediately, so the agent detects it
   without a notification from the host. The agent then sets the wall clock from the real-time
   clock. It changes nothing in a guest whose time differed from that of the host before the gap,
   or in a guest that was restored with `"clock": "continue"`, whose uptime does not jump.
3. **The interrupt for a new identity is raised only if the guest has enabled it.** The driver of
   Linux 6.18 (`vmgenid_add_of`) enables the interrupt before it stores the data that the handler
   uses. A pending interrupt therefore crashed a guest that was saved during its boot. The driver
   reads the identity before it enables the interrupt, so no notification is lost. A guest that is
   saved between the two steps can still crash. Only the guest kernel can prevent this: Linux has
   corrected the order in commit 9f8139c6145c, and the lab kernel contains this change.
4. **A snapshot contains no active priority without an active interrupt.** A vCPU that handles a
   message-signalled interrupt has an active priority, but the GIC has no active state for this type
   of interrupt. A restored GIC does not know the interrupt. On an Apple M4, where the host of the
   tests is itself a VM, the priority then remained after the end of the interrupt and masked all
   others. Hardware that follows the specification, and the emulation in KVM, clear it in any case.
5. **Another thread restores the interrupt controller.** KVM reads the tables of the ITS from the
   guest memory, and fails with `EINTR` if the thread has pending work, such as the cleanup of an
   io_uring of an earlier VM. KVM clears pending interrupts in the memory as it reads them, so a
   second attempt could lose interrupts. A new thread has no pending work.

**Rejected.**

- *A counter that never advances during a gap,* as in Firecracker. The wall clock would be behind
  after each fork.
- *A request from the host to the agent after each restore.* The host would have to wait until the
  agent responds, and Kiln would have to connect to the guest without a request of the user.
- *Several small steps.* The guest would have to run between them, so a restore after 30 days would
  need thousands of steps.

**Tests.** `a_guest_boots_and_works_during_continuous_moves` moves a guest to a new VM 98 to 188
times on an Apple M4, from its first instruction to its shutdown. Before choices 3 and 4, the guest
crashed or stopped responding. `a_guest_sees_only_a_part_of_a_long_pause` pauses a guest for 15 s,
of which the guest sees 10 s. `the_clock_is_correct_after_a_long_pause` and
`a_restored_guest_can_keep_its_own_time` check the correction by the agent.
