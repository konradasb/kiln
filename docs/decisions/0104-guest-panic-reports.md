# 0104: Guest panic reports

**Context.** A Linux guest that panics resets the machine after `panic=` seconds. To Kiln this was
the same as `reboot`: `kiln run` exited with 0, and the API reported `rebooted`. A guest that could
not mount its root disk therefore looked like a success. Firecracker 1.19.0 has no panic
notification. Cloud Hypervisor 55 has an optional pvpanic PCI device, which logs an event.

**Choice.**

- **Every x86-64 VM has a pvpanic device**, the interface that QEMU defined and that Linux and
  Windows have drivers for. It has no setting.
- **It is an ACPI device** (`QEMU0001`) with one register at I/O port 0x505, rather than a PCI
  function. It takes no PCI slot, and guests in snapshots without the device do not notice it.
- **A report by itself does nothing.** The guest continues to print its stack trace, or saves a
  crash dump with kdump. When it then resets the machine or turns it off, the VM stops with the
  reason `crashed` and the error `KILN-E0907`, and `kiln run` exits with 10.
- **`crashed` is reused**, so clients need no new stop reason. The error code tells a panic from a
  processor shutdown (`KILN-E0902`).
- **The device only sets a flag.** Any privileged program in the guest can write to the port. It can
  misreport its own VM, but cannot fill a queue of events in Kiln.

**Consequences.**

- With `lifecycle.on_reboot = "restart"`, the VM still restarts after a panic.
- A guest whose init program exits also panics, and now counts as crashed. A VM that runs a single
  command must power off or reboot at its end.
- The guest kernel needs `CONFIG_PVPANIC_MMIO`, which Kiln's own guest kernel now has. The
  configuration fragment for Firecracker's CI kernels (`ci.config`) also has it. With any other
  kernel, a panic still counts as a reboot.
- The device and its driver do not measurably slow the boot. A guest that boots and powers off took
  146.0 ms with the old guest kernel, and 147.9 ms with the new kernel and the device. The
  interquartile ranges are 12 ms and 15.5 ms wide (40 interleaved runs, 1 vCPU, by a script on the
  lab host).
- The flag is not part of a snapshot. A panicked guest that is saved in the moment before its reset
  counts as rebooted after a restore. Since decision 0142, a snapshot contains the flag.
- A guest with `panic=0` halts instead of resetting, and its VM continues to run. Since decision
  [0142](0142-immediate-panic-reports.md), Kiln reports the panic at once, and can stop the VM.
