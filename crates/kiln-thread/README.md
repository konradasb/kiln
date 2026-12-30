# kiln-thread

Threads with small stacks.

**Used by** `kiln-vmm`, `kiln-event-loop`, `kiln-command-line` · **Linux; stacks and idle threads
also on macOS** · **`unsafe`** in one module, for the CPU clocks

## The problem

A VM process has only a handful of threads: one per vCPU, one or more for devices, one that loads
the kernel. Rust gives each thread a 2 MiB stack. With stacks of 512 KiB instead, the memory
overhead of a VM fell from 4.44 to 2.50 MiB, and its startup time from 20.5 to 19.4 ms (12 runs,
[decision 0030](../../docs/decisions/0030-small-stacks.md)).

## Background: what a thread costs the host

1. **A stack is ordinary memory.** The process reserves an address range with `mmap`, and the host
   allocates a page when the thread first touches it. A large stack should therefore cost nothing
   until it is used.
2. **Transparent huge pages change that.** On x86-64, the host can back an aligned 2 MiB range with
   one huge page instead of 512 pages of 4 KiB. A 2 MiB stack is such a range. The first access then
   allocates and clears all 2 MiB, which takes 0.4 ms on an Intel Pentium J5040.

## How it works

- **`thread(name)`** returns a builder for a thread with a 512 KiB stack. A stack smaller than a
  huge page is never backed by one. Kiln starts every thread this way.
- **`IdleThread`** is started before its work is known. `kiln serve` starts two while it waits for a
  request, because starting a thread takes 0.1 ms and needs the address space lock.
- **`processor_time_of_thread`** reads the CPU time of another thread, for the metrics of a VM. For
  a vCPU thread, that includes the time of the guest.

## Failures

- **The host refuses a new thread**, for example at the limit of a control group. The caller
  receives the error of the host.
- **An idle thread receives no work.** It ends when its `IdleThread` is dropped.

## Compared with Firecracker and Cloud Hypervisor

| | Kiln | Firecracker 1.19 | Cloud Hypervisor 55 |
|---|---|---|---|
| Stack of a VMM thread | 512 KiB | 2 MiB, the Rust default | 2 MiB, the Rust default |

## Code map

| File | Contents |
|---|---|
| `lib.rs` | `thread` and the stack size |
| `idle_thread.rs` | `IdleThread` |
| `processor_time.rs`, `processor_time/` | CPU time of a thread and of the process |

## Tests

```bash
cargo test -p kiln-thread          # on any platform; CPU time only on Linux
```

## Design decisions

- [0030](../../docs/decisions/0030-small-stacks.md): stacks smaller than a huge page
- [0213](../../docs/decisions/0213-normal-time-slices-during-a-start.md): normal time slices during
  a start
- [0095](../../docs/decisions/0095-work-deferred-until-after-the-create-response.md): threads that
  are started before a request
