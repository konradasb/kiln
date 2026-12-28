# 0190: GDB stub

**Context.** A crash dump shows the state of a guest kernel, but not how the kernel got there. GDB
can stop a guest at a breakpoint if the VMM implements its remote protocol. Firecracker 1.19.0 and
Cloud Hypervisor 55.0 do so only with a build option and a socket that is configured before the
start. Firecracker ends the VM when the debugger detaches, and waits for vCPUs in a busy loop, as
does Cloud Hypervisor. Neither has watchpoints, and Cloud Hypervisor has no software breakpoints.

**Choice.**

- **A session on demand in every VM.** `GET /v1/vms/{vm}/debugger` upgrades its connection to the
  protocol, like the console. `kiln debug` connects it to standard input and output, which GDB
  supports with `target remote | kiln debug web`. The session needs no port, inherits the access
  control of the API, and works over mutual TLS.
- **No cost without a session.** A vCPU learns about a debugger only from the result of `KVM_RUN`.
  The settings of KVM are made at the attachment and removed at the end.
- **A custom implementation of the protocol**, the crate `kiln-debugger`. It is a state machine
  without input and output, so it runs in the control thread, which must not block. It contains the
  page-table walk for 4 and 5 levels on x86-64 and for all three granules on aarch64. The depth of a
  walk is limited by the format, and all addresses are checked.
- **Breakpoint instructions are in the memory only while the guest runs.** Each stop removes them,
  if the guest has not overwritten them. A dump, a snapshot or a clone can therefore never contain
  one. Kiln maintains the instruction caches after each write on aarch64.
- **A software breakpoint without memory becomes a hardware breakpoint.** `break start_kernel` thus
  works before the kernel has enabled paging.
- **All vCPUs stop together.** The control thread first pauses the VM, and then reports all traps
  until that pause at once. A vCPU thread reads and changes the registers of its own vCPU, because
  only this thread may use it.
- **Traps of the guest go back to the guest.** KVM forwards every breakpoint exception during a
  session. Kiln injects those that do not belong to the debugger, on aarch64 by an emulated
  exception entry.
- **The debugger owns the execution.** Requests that pause or resume the VM themselves fail with
  KILN-E0315, instead of an implicit end of the session. A kill always works, and `kiln pause` stops
  the guest like Ctrl-C.
- **A reboot and a panic are stops.** The dump of a panic is written after the removal of the
  breakpoints, and before the debugger can change anything.
- **A lost connection is a detachment**, so a crashed debugger cannot leave a VM paused.
- **`KVM_SET_GUEST_DEBUG` is permitted for the vCPU threads.** It affects only the process's own
  guest. An attacker in such a thread already controls all registers of this guest.

**Rejected.**

- **The crate `gdbstub`.** Both other VMMs use it. It brings 6 crates and a second one for the
  architectures, and does not contain the page-table walk, the management of breakpoints or the
  return of foreign traps, which are most of the work. The packets themselves are about 300 lines,
  and have property tests and a fuzz target here.
- **A Unix socket or a TCP port of its own**, as in the other VMMs. It needs a path or a port before
  the start, and a second access control.
- **A thread for the debugger.** It would share the machine with the control thread, and need locks
  for every state of the lifecycle.
- **A session that ends at a snapshot or a fork.** The user would lose breakpoints because of a
  timer that creates snapshots.
- **Execution of single vCPUs while others are stopped** (*non-stop mode*). A kernel whose vCPUs
  stop separately soon reports lockups.

**Consequences.** The guide is [debugging.md](../debugging.md). Hardware breakpoints that the guest
sets for itself have no effect during a session. The floating-point registers are not available. If
the memory of a restored guest is still missing, an access of the debugger blocks the control thread
until the page has arrived or the pager reaches its time limit.

**Later change.** Most floating-point and vector registers are now available.
[debugging.md](../debugging.md#memory-and-registers) lists the exceptions.
