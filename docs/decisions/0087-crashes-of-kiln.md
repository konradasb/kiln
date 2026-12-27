# 0087: Kiln crash handling

**Context.** Firecracker writes its metrics and a log line when a signal kills it. If the signal
interrupts a thread that holds the lock of the metrics, the log, a device or the allocator, the
handler deadlocks on its own thread, and the VMM neither works nor exits (Firecracker issues #6416
to #6419). On a stack overflow, the handler cannot even run (#6462).

Kiln had no handler that could deadlock, and therefore none that reported anything. A review of
crash behaviour found two more bugs. The Rust standard library's handler, and Kiln's own `SIGBUS`
handler, restore the signal's default disposition, and the seccomp filters did not allow that. An
abort after a panic sends a signal, which most threads were not allowed to do either. Every such
crash therefore ended as a "bad system call", with a spurious violation in the host's journal.

**Choice.**

- **A crash is reported in one message on standard error**: which signal or panic, in which thread,
  and where in the binary or source. For a background VM, `kiln logs --kiln` shows it.
- **The handler takes no lock, allocates nothing and never waits.** The message is assembled on the
  stack and written with a single call that fails if a pipe is full. The message is then lost, and
  the process exits regardless.
- **It runs on an alternate signal stack**, which the standard library gives every thread, with all
  other signals blocked.
- **Nothing is saved or cleaned up.** No metrics, no log, no sockets. Whatever manages VMs must
  already expect a process to disappear, for example after `kill -9`, so there is one case to handle
  instead of two.
- **A fault terminates the process with its signal**, leaving the thread unchanged in the core dump.
  A signal sent by another party terminates it with the shell's exit code for that signal, 128 plus
  the signal number.
- **A panic terminates it with 134**, in any thread and in every build, without a signal.
- **A failed allocation terminates it with 134** and a report of its size (added on 2026-12-24). The
  global allocator of the `kiln` binary makes the report, because the standard library has no stable
  hook. Its own report takes a lock, may block on a full pipe, and opens files if `RUST_BACKTRACE`
  is set, which a confined thread may not do. It then aborts with a signal. An allocator cannot
  recognise fallible allocations, so these terminate the process too. The standard library uses them
  to read whole files; Kiln therefore reads spec and CPU profile files up to 1 MiB only.
- **`SIGXFSZ` is blocked.** A guest could trigger it with its output. A failed write is enough.
- **A forbidden system call still kills the process immediately, without a handler.** A thread that
  makes one may be under guest control by then, and must not execute another instruction. The host's
  journal records which call it was.
- **All threads may now call `rt_sigaction`, `pwritev2`, and `prctl` for their name.** A thread that
  a guest has taken over can write to the memory of all other threads, so signal handlers give it no
  new capability.

**Rejected.**

- *Allowing all threads to send signals*, so that abort works. The seccomp filter cannot restrict
  which process receives them, and other VMs of the same user are possible targets.
- *Replacing the `abort` function of the C library*, to keep fallible allocations. The standard
  library would still make its report first, with the lock and the backtrace.
- *A handler that wakes another thread to do more work.* That thread may block on a lock held by the
  crashed thread.
- *A watchdog process that reports crashes.* It would cost memory for every VM. The next `kiln ps`
  detects the crash.

**Evidence.** Tests crash a confined thread in each way, including failed allocations: while it
holds locks, with a full stack, with a full pipe as standard error, and by signals at 60 points
while it prints and allocates. Kiln itself is signalled at 40 points while it creates a machine and
runs a guest, and keeps running when its output file cannot grow. Each process exits and reports the
reason exactly once.
