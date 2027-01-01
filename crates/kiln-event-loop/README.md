# kiln-event-loop

Edge-triggered event loop for device threads.

**Used by** all device crates and `kiln-vmm` · **Uses** `kiln-confinement`, `kiln-event`,
`kiln-thread` · **Works on** Linux and macOS · `unsafe` for system calls

## The problem

A VM has a dozen devices, and most of them are idle most of the time. A thread for each queue uses
host memory and a scheduler entry even while its device is idle. A single thread for everything
limits a VM with fast disks to one CPU. Kiln separates the two questions: a device is written as a
*task*, and the configuration decides how many threads run the tasks.

An idle VM with 1 vCPU, one disk and one network card has these threads:

| | Kiln | Firecracker | Cloud Hypervisor |
|---|---:|---:|---:|
| Threads only for virtio devices | 1 | 0 | 4 |
| All threads of the process | 5 | 3 | 9 |

They were counted on an Intel Pentium J5040 with Firecracker 1.19.0 and Cloud Hypervisor 55.0,
without the thread that KVM adds to each process. Firecracker serves the devices on its main thread.

## Background: epoll

**Waiting for many files.** Devices wait for events: the guest has filled a queue, a frame has
arrived at the tap device, or a disk request has completed. Linux represents each of these as a file
descriptor. A thread registers them with an *epoll* instance, and one system call, `epoll_wait`,
returns those that are ready.

**Eventfds.** An *eventfd* is a file descriptor for a counter. A write increments the counter and
wakes up the waiting thread. KVM writes to one when the guest notifies a queue, and io_uring when a
request completes.

**Level-triggered and edge-triggered.** By default, epoll reports a file for as long as it is
readable. An eventfd must then be read after each event, which is one more system call per
notification. In *edge-triggered* mode, epoll reports a file once for each new event, and nothing
has to be read. The price is an obligation: a thread that ignores an event is not told again.

## How it works

```mermaid
flowchart TD
    W[epoll_wait] --> E[run the tasks that have events]
    E --> C[continue the tasks that have more work<br>or whose pause has ended]
    C --> K[execute commands from other threads]
    K --> F[finish the stopping tasks that are idle]
    F --> W
```

**A task** implements the trait `Task`. The worker calls `run` with the reason: a source is ready,
or the task should continue. The task does a bounded amount of work without blocking, and returns
its state:

| State | Meaning | Next run |
|---|---|---|
| `Waiting` | no more work | at the next event of a source |
| `More` | the task has more work, but yields to the others | in the next turn |
| `Paused(time)` | a rate limit does not allow more work yet, or a disk holds a batch of requests | at that time, or at an event |

While a task has more work, `epoll_wait` only polls. A pause becomes the timeout of `epoll_pwait2`,
so that no timer is needed. This variant of `epoll_wait` takes nanoseconds instead of milliseconds,
because the pauses of a disk last only 50 µs. By default, Linux may end the sleep of a thread 50 µs
late, to combine timer interrupts. The worker sets this *timer slack* to 1 ns.

**On macOS**, the worker waits with `kqueue`, which has edge-triggered reports too. An event is a
kernel queue there, and a queue in another one is reported only once until somebody reads it. The
worker therefore takes each reported event before it runs the task. For the task, this makes no
difference: it registers an event with `Sources::add_event`, and never takes it.

**A source** is a file that a task has registered, with a token that the task chose. All sources are
edge-triggered. This rule follows for every task: on `Wakeup::Continue`, it must check all its
sources, because earlier events are not reported again.

**A stop has two phases,** because a disk request in flight writes to guest memory and cannot be
abandoned:

```mermaid
sequenceDiagram
    participant V as VM
    participant W as worker
    participant T as task
    V->>W: stop
    W->>T: begin_stop
    Note over T: starts no new requests
    W->>T: a request has completed
    W->>T: is_idle?
    T-->>W: yes
    W->>T: finish
    T-->>V: output, such as the queues
```

A pause, a snapshot and a fork stop all tasks in this way, and get the queues of each device in a
consistent state. The stop can be cancelled until the task is idle. Kiln does that when a device
does not become idle in time. A device with several tasks reports each of them as idle only when all
are, so that a cancelled stop finds all of them.

**The path of a wakeup is short.** A guest that exchanges small messages with its host wakes up the
worker twice for each round trip. After each sleep, little of the worker's code is still in the CPU
caches. The loop therefore checks for commands only after their event, and for finished tasks only
while one is stopping.

## How it fails

- **A task blocks or loops.** All tasks of that worker stall, and the vCPUs continue. No mechanism
  prevents this. Tasks use non-blocking files, io_uring and files in memory, and limit the work of
  each run. A disk that must use synchronous requests has a worker of its own.
- **A task ignores an event.** The device hangs until the next event. The tests of each device cover
  this case, because it is the typical bug of edge-triggered loops.
- **A task panics.** The release build aborts the whole VM process.
- **A worker makes a system call outside its seccomp filter.** The kernel kills the VM process.
- **The process reaches its limit of file descriptors.** The start of the worker or the device
  returns an error.

## Compared with Firecracker and Cloud Hypervisor

This table describes Firecracker 1.19.0 and Cloud Hypervisor 55.0.

| | Kiln | Firecracker | Cloud Hypervisor |
|---|---|---|---|
| Threads for devices | configurable, one by default | the main thread, or one for each queue of a disk with the option `num_queues` | one or more for each virtio device |
| Trigger mode | edge | level, and edge for the tap device | level |
| One device can delay others | on the same worker | on the main thread | no |
| Rate limits | timeout of `epoll_pwait2` | one timerfd for each limiter | one timerfd for each limiter |

## Code map

| File | Contents |
|---|---|
| `task.rs` | the trait `Task`, the reason for a run, and its result |
| `sources.rs` | registration of files and events for a task |
| `epoll.rs` | registration and wait on Linux |
| `epoll/precise_wait.rs` | the system call for a wait with a precise timeout (`unsafe`) |
| `kernel_queue.rs` | registration and wait on macOS, with `kqueue` (`unsafe`) |
| `worker.rs` | the thread |
| `worker/handles.rs` | the commands to the thread, and the handles to running and stopping tasks |
| `worker/event_loop.rs` | the loop itself |
| `worker/stepped.rs` | a worker without a thread (feature `stepped`) |
| `synchronization.rs` | the primitives for shared state, which the concurrency model replaces |

## Tests

```bash
cargo test -p kiln-event-loop
RUSTFLAGS="--cfg loom" cargo test -p kiln-event-loop --test restart_model
```

- Unit tests run tasks that report each wakeup. They cover fairness, pauses, both phases of a stop
  and its cancellation.
- With the feature `stepped`, a test runs the loop turn by turn on its own thread. The fuzz targets
  for devices use it to be deterministic.
- `restart_model.rs` checks with [loom](https://github.com/tokio-rs/loom) that no command to a
  worker is lost during a stop, its cancellation and the start of the next task.

## Design decisions

- [0008](../../docs/decisions/0008-threads-and-io.md): tasks and workers
- [0082](../../docs/decisions/0082-rate-limits.md): pauses without a timer
- [0146](../../docs/decisions/0146-disk-batches-on-a-shared-cpu.md): pauses of microseconds
