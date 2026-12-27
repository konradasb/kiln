# kiln-thread

Threads with small stacks and configurable time slices.

**Used by** `kiln-vmm`, `kiln-event-loop`, `kiln-command-line` · **Linux; stacks and idle threads
also on macOS** · **`unsafe`** in two modules, for system calls

## The problem

A VM process has only a handful of threads: one per vCPU, one or more for devices, one that loads
the kernel. The default settings of these threads are expensive:

- **Stacks.** Rust gives each thread a 2 MiB stack. With stacks of 512 KiB instead, the memory
  overhead of a VM fell from 4.44 to 2.50 MiB, and its startup time from 20.5 to 19.4 ms (12 runs,
  [decision 0030](../../docs/decisions/0030-small-stacks.md)).
- **Time slices.** When 16 VMs boot at once on two CPUs, long time slices start 15.50 VMs per second
  instead of 15.17 (medians of 20 runs,
  [decision 0035](../../docs/decisions/0035-long-turns-while-a-vm-starts.md)).

## Background: what a thread costs the host

1. **A stack is ordinary memory.** The process reserves an address range with `mmap`, and the host
   allocates a page when the thread first touches it. A large stack should therefore cost nothing
   until it is used.
2. **Transparent huge pages change that.** On x86-64, the host can back an aligned 2 MiB range with
   one huge page instead of 512 pages of 4 KiB. A 2 MiB stack is such a range. The first access then
   allocates and clears all 2 MiB, which takes 0.4 ms on an Intel Pentium J5040.
3. **The scheduler shares CPUs in time slices.** When there are more runnable threads than CPUs,
   each thread runs for about 3 ms before the next one. The next thread finds the CPU caches filled
   with data of the previous one.

## How it works

- **`thread(name)`** returns a builder for a thread with a 512 KiB stack. A stack smaller than a
  huge page is never backed by one. Kiln starts every thread this way.
- **`LongTimeSlices`** covers a boot. `begin` requests slices of 12 ms for the calling thread, and
  new threads inherit them. `end` restores the default for every thread that is listed in
  `/proc/self/task`. A thread with long slices gets no larger share of CPU time.
- **`ChosenThreads`** limits the long slices to threads that request them for themselves. `kiln
  serve` uses this for the threads that it prepares for a boot, and it needs no `/proc`. A jailed VM
  therefore boots with long slices too.
- **`IdleThread`** is started before its work is known. `kiln serve` starts two while it waits for a
  request, because starting a thread takes 0.1 ms and needs the address space lock.
- **`processor_time_of_thread`** reads the CPU time of another thread, for the metrics of a VM. For
  a vCPU thread, that includes the time of the guest.

```mermaid
sequenceDiagram
    participant M as main thread
    participant L as loader thread
    participant V as vCPU thread
    M->>M: LongTimeSlices::begin
    M->>L: start (inherits 12 ms slices)
    M->>V: start (inherits 12 ms slices)
    Note over V: the guest boots
    L->>L: boot files are loaded: normal slices for itself
    L->>L: after 2 s, or at a snapshot: LongTimeSlices::end
    Note over M,V: all threads have normal slices
```

## Failures

- **Time slices are an optimisation.** If `begin` fails, `kiln-vmm` logs the error and continues. A
  jail has no `/proc`, so a VM that is restored in a jail has normal slices. Linux before 6.12
  accepts the request and ignores it.
- **`end` opens no file.** The loader thread is confined by seccomp by then, so `begin` opens the
  directory in advance.
- **A vCPU thread may not change its own scheduling.** Its seccomp filter forbids the system call,
  because an attacker who controls the thread could request real-time priority.

## Compared with Firecracker and Cloud Hypervisor

| | Kiln | Firecracker 1.19 | Cloud Hypervisor 55 |
|---|---|---|---|
| Stack of a VMM thread | 512 KiB | 2 MiB, the Rust default | 2 MiB, the Rust default |
| Time slices during boot | 12 ms | host default | host default |

## Code map

| File | Contents |
|---|---|
| `lib.rs` | `thread` and the stack size |
| `idle_thread.rs` | `IdleThread` |
| `time_slices.rs` | `LongTimeSlices`, through `sched_setattr` |
| `processor_time.rs` | CPU time of a thread and of the process |

## Tests

```bash
cargo test -p kiln-thread          # on any platform; time slices and CPU time only on Linux
```

The test that changes time slices needs a kernel that honours them, so it runs only on the lab host.

## Design decisions

- [0030](../../docs/decisions/0030-small-stacks.md): stacks smaller than a huge page
- [0035](../../docs/decisions/0035-long-turns-while-a-vm-starts.md): long time slices during boot
- [0209](../../docs/decisions/0209-normal-time-slices-at-a-snapshot.md): normal time slices at a
  snapshot
- [0095](../../docs/decisions/0095-work-deferred-until-after-the-create-response.md): threads that
  are started before a request
