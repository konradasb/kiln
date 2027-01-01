# 0311: Guest clocks after the sleep of a Mac

**Context.** Hypervisor.framework bases the counter of a guest on `mach_absolute_time`, which stands
still while the Mac sleeps. The guest noticed nothing, and its wall clock was late by the length of
each sleep. The guest agent corrects the wall clock after a pause or a restore, but it detects them
by a jump of the counter ([0116](0116-aarch64-restore.md)), and there was none.

**Choice.** A sleep of the Mac is a pause of the guest.

- **The counter advances by the sleep, but at most by 10 s,** as after any other pause. The sleep and
  a pause around it count as one gap, also before a snapshot. After a short sleep, all clocks are
  correct. After a longer one, the agent detects the jump, and sets the wall clock from the
  real-time clock. To set the counter, the VM pauses its vCPUs briefly.
- **The length of the sleep is the growth of the difference between two clocks of macOS,**
  `CLOCK_MONOTONIC_RAW` and `CLOCK_UPTIME_RAW`. Only the first one includes the sleep.
- **The kernel reports the end of a sleep.** The process of the VM registers a Mach port with
  `host_request_notification`. The kernel sends a message to such ports when the wall clock jumps,
  which includes the end of a sleep. libdispatch uses the same message for its timers. The control
  thread waits for the port together with its other files, so an idle VM has no additional wakeups.
  The registration needs no service of macOS, and the sandbox profile of a VM permits it unchanged.
- **The VM also compares the clocks whenever it handles a request or an event.** A missing message
  therefore delays the correction, but does not prevent it.
- **The agent tolerates a single difference between the clocks.** After the sleep, the guest can run
  for some milliseconds before the counter advances. A comparison of the agent in this time finds a
  late wall clock without a jump, which previously meant that the guest had a time of its own.

**Rejected.**

- *A periodic comparison on the host.* It would wake up every idle VM.
- *A comparison when a vCPU returns from a wait.* An idle guest has such returns only for its own
  timers, each would take longer, and a vCPU cannot pause the others.
- *Notifications of IOKit or `notifyd` about the power state.* They need services that the sandbox
  profile denies. Access to them would also be open to an attacker in the process of the VM.
- *A periodic comparison with the real-time clock in the agent.* The agent could not tell a sleep of
  the Mac from a time that a user of the guest has set.
- *A counter that includes the sleep completely.* Linux does not tolerate it (0116).

**Limits.** A guest without the agent has a late wall clock after a sleep of more than 10 s, as after
a long pause. `hwclock -s -u` in the guest corrects it.

**Tests.** No test puts a Mac to sleep.
`the_counter_of_a_guest_advances_after_a_sleep_of_the_host` simulates sleeps of 6 s and 1 h: the
counter of a Linux guest advances by 6 s and 10 s. `each_end_of_a_sleep_makes_the_file_readable`
sends the message of the kernel to the port.
