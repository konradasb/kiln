# 0227: VM deadlines

**Context.** A program that controls VMs can crash, and a host can lose its connection to the
control plane. The VMs then continue to run. This prevents a restart of the same workload on another
host, because two VMs could write to the same volume. It also means that a maximum lifetime ends
with the program that enforces it. Only the process of the VM exists for exactly as long as the VM.

**Choice.** `lifecycle.deadline` has a time, `after_ms`, and an action, `pause` or `stop`. The
process of the VM performs the action when the time has passed. A client extends the deadline with
`PATCH`, which starts the time again.

- **The time is relative**, so that the clocks of the client and of the host can differ. Its clock
  is `CLOCK_BOOTTIME`, which includes a suspension of the host.
- **A VM whose deadline has passed cannot run.** The VM compares the deadline with the clock
  whenever the guest is about to run. `start`, `resume`, the end of a snapshot and a debugger
  therefore cannot continue the guest between the deadline and the reaction of the control thread.
  `fork` is refused as well, because a child has a new deadline.
- **An extension after the deadline does not resume the VM.** The deadline first takes effect, with
  its event. The client may no longer own the workload, and must decide.
- **The deadline can change in every state**, and is the last change of a request. A failed request
  thus never extends it.
- **Zero is invalid.** A client that computes the time from a lease gets zero when the lease has
  expired, and must not extend anything then. An empty deadline removes the current one.
- **A copy has the same time and action, and its time starts again.** Without the deadline, a copy
  would escape its limit. With the remaining time, a snapshot would soon become useless. The creator
  of the copy can override the deadline.
- **A migrated VM keeps the remaining time**, because it is the same VM. The state of the machine
  contains this time only during a migration. A new deadline in the overrides replaces it.
- **Two timers.** The control thread waits for a `timerfd` together with its clients, so an idle or
  slow client delays nothing. The control thread itself can wait for storage, for example during the
  creation of a snapshot. A POSIX timer with `SIGKILL` therefore ends the process 10 s after the
  deadline, without the participation of any thread. The control thread deletes this timer as soon
  as the vCPUs are halted. The pause of a vCPU that does not react fails after 5 s, which is less
  than these 10 s.
- **The clock of the POSIX timer excludes a suspension of the host.** Otherwise, both timers would
  expire at the same moment after the suspension, and kill processes that could react.
- **The snapshot format has the number 4**, because an earlier version would refuse the new field
  ([0048](0048-the-snapshot-format.md)). Format 3 needs no conversion.

**Rejected.**

- *An absolute time.* It requires synchronised clocks, and a jump of a clock would move the
  deadline.
- *A separate process, or a unit of systemd, as a watchdog.* It can fail independently of the VM,
  and a jail contains neither.
- *A thread instead of the POSIX timer.* It cannot run while the process is stopped, and needs a
  system call filter of its own.
- *Only the POSIX timer.* A killed process has no paused guest, reports no events, and does not
  flush the overlays of the disks.
- *A heartbeat request of its own.* It would be a second way to change a field of the spec.
- *Completion of all outstanding storage requests before the deadline counts as met.* Storage that
  no longer answers would delay the pause without limit.

**Known limits.**

- Writes that the host kernel has already accepted can reach the storage after the deadline. Shared
  storage needs a reservation of its own.
- A control thread that is occupied for more than 10 s after the deadline is killed even if the
  guest was already paused by a client.
- The kernel ignores `SIGKILL` from a timer for the first process of a PID namespace. Kiln as the
  main process of a container needs an init process.
- The remaining time of a migrated VM does not include the time from the pause at the source to the
  creation of the VM at the destination. An extension in this period is lost.
