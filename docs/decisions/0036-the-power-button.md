# 0036: ACPI power button

**Context.** `kiln stop` cut a VM's power, and any data the guest had not yet written was lost. A
guest needs to be told to shut down.

**Choice.**

- **An ACPI power button.** Linux and Windows support it without anything installed in the guest.
  Firecracker instead sends Ctrl-Alt-Del on an emulated keyboard, which requires a keyboard driver
  and means "restart".
- **No registers.** The button is an edge on line 5 of the I/O APIC, which has only eight. The ACPI
  tables define a Generic Event Device, whose only method notifies the button driver of a press.
  Cloud Hypervisor's method first reads a register to identify the event, because it has several.
  Kiln has only one, so a hostile guest has nothing to touch.
- **The API only presses the button.** `POST /v1/vms/{vm}/shutdown` returns immediately, because
  there is no way to know whether the guest will comply. A client that wants to wait polls the VM's
  state, and `POST /v1/vms/{vm}/stop` terminates the VM as before.
- **`kiln stop` waits** for 10 s, unless `--timeout` specifies otherwise, then terminates the VM and
  reports that it did. Several VMs are asked to shut down concurrently and share that timeout.
  `--force` skips the shutdown request.
- **A paused VM is refused.** Its guest cannot shut down, and silently terminating it would lose its
  work. A VM that has never run has no work to lose and is terminated.

**Repetition.** A button press before the guest is listening has no effect. Debian 13 and Ubuntu
26.04 often missed the press if `kiln stop` followed directly after the start of the guest agent,
and Kiln killed the VM after the timeout. `kiln stop` and the signal handling of `kiln run`
therefore press the button again each second. A guest that is already shutting down ignores the
button: 12 of 12 such VMs then shut down within 3 s, with Debian 13, Ubuntu 26.04 and Alpine 3.25.
The API still presses it once for each request.
