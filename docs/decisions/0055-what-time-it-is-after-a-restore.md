# 0055: Guest time after a restore

**Context.** A guest has a clock from KVM, a time stamp counter (TSC) in each vCPU, and timers
driven by one or the other. A snapshot can be restored a second or a month later, and on a host
whose TSC reads differently. Until now, the clocks resumed from their saved values, so the wall
clock of a restored guest was behind. Firecracker and Cloud Hypervisor both had clocks that jumped,
drifted apart or differed between vCPUs, and fixed that in 2026.

**Choice.**

- **A restored guest has the correct time**, unless its user asks for `"clock": "continue"`. A guest
  with a wrong wall clock sees certificates as not yet valid, and services reject its signatures,
  with nothing to tell the user why. The elapsed time is treated like a pause: it passes for the
  guest, and timers that are due expire immediately.
- **`continue` is for guests that must not notice the gap.** Program timeouts do not expire, and the
  wall clock stays behind until something in the guest sets it, for example from the host's time
  through `/dev/ptp0`.
- **A single reference instant for all clocks.** KVM reports its clock, the wall clock and the host
  TSC at one instant. A vCPU's TSC is the host TSC plus a fixed offset, so its value at that same
  instant is known exactly, whenever it is queried. All clocks are then advanced by the same
  duration. vCPUs whose TSCs were synchronised to the tick remain so, which lets KVM keep the
  guest's clock readable without an exit.
- **Clocks start when the guest does.** A restored VM can wait hours for its first request. Until it
  runs, it keeps the saved clocks, and a snapshot of it contains them too.
- **The guest is told of every pause** (`KVM_KVMCLOCK_CTRL`). Without this notification, Linux
  mistakes an elapsed month for a stuck processor and logs it, or panics if configured to do so.
- **A timer's deadline is read before the rest of the vCPU state.** If the timer fires in between,
  the guest gets one spurious interrupt. In the reverse order, it could lose the only interrupt it
  is waiting for.
- **A different TSC frequency is scaled by the processor, or the restore is refused** with
  `KILN-E0501`. Guests learn the frequency at boot and do not query it again. KVM can also correct
  the TSC at each guest entry, but it runs wrong between entries. Differences of up to 250 parts per
  million are left uncorrected, which is also KVM's threshold.
- **The gap is stolen time.** *Update:* the scheduler of Linux could overflow after a gap of more
  than about 29 hours, so the guest now learns the gap as stolen time
  ([0210](0210-stolen-time-after-a-pause.md)).

**Rejected.**

- *Continuing by default*, as Firecracker does. It is the smaller surprise for a program that
  measures how long something took, and the larger one for any program that talks to others.
- *Saving the TSC value that each vCPU reads, and writing it back.* The vCPUs read and write at
  different instants, and end up some microseconds apart. Both other projects did that first, and
  then copied the offset of the first vCPU to all vCPUs. That also changes the offsets for a guest
  that has deliberately set its TSCs apart.

**Evidence.** Tests restore a guest from a snapshot that appears to be a month old. Its uptime and
wall clock are ahead by that month, a 29-day timer has expired and a 31-day timer has not, and Linux
reports no problem, with either the TSC or the KVM clock as its clocksource. Without the pause
notification, the test fails with a soft lockup. After ten restores, five of them spanning more than
a month, the TSCs of three vCPUs have advanced by the same number of ticks.

**Known limits.**

- No available host can scale the TSC, so that code path has run only in unit tests.
- A local APIC timer in count-down mode, with no deadline, resumes with the time it had left. Linux
  does not use this mode if deadline mode is available.
- Linux before 6.10 may compute one wrong time right after a jump of more than a few minutes. A
  guest for which that matters can use `continue`.
- `hangcheck-timer` in Linux logs the jump, and by default does nothing else.
