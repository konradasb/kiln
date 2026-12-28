# 0142: Immediate panic reports

Until now, Kiln used the report of the pvpanic device only when the guest reset the machine or
turned it off afterwards ([0104](0104-guest-panic-reports.md)). A kernel with `panic=0`, which is
the default of Linux, halts instead. Its VM continued to run, and `kiln ps` showed it like a healthy
one. QEMU shuts a VM down at the report by default. Cloud Hypervisor 55 writes a line to its event
monitor. Firecracker 1.19.0 has no such device.

## Decision

- **The first report after a boot sends a machine event.** Later writes to the register have no
  effect until the next boot, so a guest cannot fill the queue of events.
- **Clients receive the event `panicked`, and the VM has the field `panicked`.** A panic is not a
  state of the VM: a panicked guest can be running or paused, and can still be saved, for example to
  examine its memory. `kiln ps` shows `running (panicked)`.
- **`lifecycle.on_panic = "stop"` stops the VM at once**, with the reason `crashed` and the error
  `KILN-E0907`. It takes precedence over `on_reboot = "restart"`, because it prevents the reboot.
- **The default is `"continue"`.** Kiln's default kernel arguments contain `panic=1`, so most guests
  reboot by themselves after one second. A guest with kdump must run its crash kernel after the
  report.
- **A snapshot contains the flag.** A halted guest is still halted after a restore, but its panic is
  not reported again.

## Consequences

- With `"stop"`, the console output ends with the stack trace. Linux prints the cause and the trace
  before it reports the panic.
- A stop at the panic while a snapshot copies the disks is postponed until the copy is complete,
  like a reboot.
- A privileged program in the guest can report a panic that did not happen. With `"stop"`, it can
  stop its own VM, which it can also do with a power-off.
- A snapshot at the panic, taken by Kiln itself, is not part of this decision. A client can take one
  when it receives the event. The option for it came later
  ([0239](0239-snapshots-at-a-guest-panic.md)).
