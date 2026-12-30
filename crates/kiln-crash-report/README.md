# kiln-crash-report

Crash reports for panics, fatal signals and failed allocations of the Kiln process.

**Used by** `kiln-command-line`, `kiln` · **Uses** `kiln-error-codes` · **Works on** Linux and macOS ·
**`unsafe`** for signal handlers and the allocator

## The problem

A crashed VMM must do two things: report the reason, and exit. The second is harder than it looks. A
signal can interrupt a thread at any instruction, including one that holds a lock. A handler that
needs the same lock waits forever, and the process neither runs its guest nor exits. Whatever
manages the VMs still sees a live process.

Kiln's handlers take no lock. A test sends a signal to a process at 60 different points while it
prints, allocates and holds locks. Each process exits, and each reports the reason exactly once:

```text
error: Kiln crashed: SIGSEGV for the address 0x10, in the thread `worker` at kiln+0x4f2a1c
  fix: this is a bug in Kiln 1.0.0, so please report it with this message
  more: kiln explain KILN-E0306
```

On macOS, a crash in a library of the system names the library instead, such as
`libsystem_platform.dylib+0x1b20`.

## Background: how a process crashes

**Signals.** An invalid memory access makes the kernel send a signal, such as `SIGSEGV`, to the
thread. By default, the signal terminates the process without a message. A program can install a
*handler* instead: a function that the kernel runs on the interrupted thread.

**Async-signal safety.** The interrupted function never continues while the handler runs. If it was
in the middle of `malloc` or `printf`, their locks stay held. A handler may therefore call only a
short list of functions, which excludes almost all of a standard library.

**Stack overflow.** A thread whose stack is full has no room for a handler either. The kernel can
run handlers on an *alternate signal stack*, which each thread must allocate in advance.

**Panics.** A failed check in Rust code *panics*. Kiln's release build does not unwind: it runs a
hook and terminates.

**Confinement.** Each thread of Kiln has a *seccomp* filter, a list of the system calls that it may
make. Any other call kills the process, and the kernel records it in the journal of the host. Most
threads may not send signals, so they cannot call `abort` to terminate.

## How it works

```mermaid
flowchart TD
    S[fatal signal] --> H[handler on the alternate stack]
    P[panic] --> K[panic hook]
    A[failed allocation] --> R[ReportingAllocator]
    H --> M[assemble a message on the stack]
    K --> M
    R --> M
    M --> W[write it with one system call]
    W --> E{cause}
    E -->|fault| D[default action of the signal]
    E -->|signal from a process| X[exit with 128 + signal number]
    E -->|panic or allocation| Y[exit with 134]
```

**The message** has a fixed size of 1 KiB and needs no memory from the heap. The write fails instead
of blocking if standard error is a full pipe. Before Linux 6.4, the kernel does not offer such a
write for pipes, so the handler first asks whether the pipe accepts data. The message is then lost,
and the process exits regardless. For a background VM, `kiln logs --kiln` shows the message.

**A fault keeps its signal.** After the report, the handler restores the default action and returns.
The instruction faults again, and the signal terminates the process. A core dump then contains the
thread in its original state. macOS does not report whether a process sent the signal. The handler
there therefore also sends the signal to its own thread, and the message names a fault in both cases.

**A failed allocation** is reported by an allocator that wraps the real one. The Rust standard
library would report it too, but takes a lock, may open files for a backtrace, and then calls
`abort`. A confined thread may do neither of the last two. The wrapper adds one comparison with null
to each allocation.

**Nothing is cleaned up.** Kiln writes no metrics and removes no sockets after a crash. Whatever
manages VMs must already expect a process to disappear without a message, as after `kill -9`.

## How it fails

- **Standard error is a full pipe.** The message is lost, and the exit status remains.
- **A thread makes a forbidden system call.** The kernel kills the process without a handler,
  because the guest may control the thread. The journal of the host has the number of the call.
- **The kernel kills the process for lack of memory.** The journal has the reason. The wrapper of
  the allocator only sees requests that the kernel refuses.
- **A fallible allocation fails.** The process terminates as for any other allocation, because an
  allocator cannot distinguish them. Kiln therefore reads files of unknown size with a limit.

## Compared with Firecracker and Cloud Hypervisor

This table describes Firecracker 1.19.0 and Cloud Hypervisor 55.0.

| | Kiln | Firecracker | Cloud Hypervisor |
|---|---|---|---|
| Signals with a report | `SIGSEGV`, `SIGBUS`, `SIGILL`, `SIGFPE` | `SIGSEGV`, `SIGBUS`, `SIGILL`, `SIGSYS` and others | `SIGSYS` |
| Handler takes locks | no | yes, for the log and the metrics | no |
| Panic | report, exit code 134 | log and metrics, then abort | report of the standard library |
| Failed allocation | report, exit code 134 | report of the standard library, then abort | report of the standard library, then abort |
| Forbidden system call | killed by the kernel, record in the journal | log and metrics, then exit | report, then the default action |

Firecracker's issues #6416 to #6419 describe deadlocks in its handlers, and #6462 describes a stack
overflow that its handler cannot report.

## Code map

| File | Contents |
|---|---|
| `lib.rs` | installation of the reports, and the panic hook |
| `signals.rs` | the signal handler |
| `signals/linux.rs`, `signals/macos.rs` | the calls that the handler may use |
| `signals/macos/loaded_images.rs` | the program or the library of an address on macOS |
| `failed_allocations.rs` | the wrapper of the allocator |
| `message.rs` | the buffer for a message |

## Tests

```bash
cargo test -p kiln-crash-report          # on Linux or macOS
cargo test -p kiln --test crashes        # on a lab host, with a real VM
```

- Each test crashes a separate process, in a thread with the seccomp filter of a device worker. The
  crashes cover faults, a stack overflow, panics and failed allocations, with and without locks.
- One test makes standard error a full pipe, and one a nearly full pipe.
- The tests of `kiln` send signals at 40 points while a VM starts and runs, and limit the memory of
  the process.

## Design decisions

- [0087](../../docs/decisions/0087-crashes-of-kiln.md): crash handling
- [0034](../../docs/decisions/0034-the-allocator.md): the allocator of the `kiln` binary
