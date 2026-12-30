# kiln-event

Event that one thread signals, and for which an event loop waits.

**Used by** the macOS parts of `kiln-event-loop` and `kiln-hypervisor` · **Works on** Linux and
macOS · **Uses `unsafe`** for system calls on macOS

The threads of a VMM wake each other up with events. Linux has `eventfd` for this purpose, which is
a file, so a thread can wait for events and for sockets in one call. macOS has no such file, but its
event queue (`kqueue`) can contain an event that the program triggers itself, and one queue can
watch another. An `Event` on macOS is therefore a queue with one such event.

| Function | Linux | macOS |
|---|---|---|
| `Event::new` | `eventfd` | `kqueue`, `EVFILT_USER` with `EV_CLEAR` |
| `Event::signal` | a write of 1 | `NOTE_TRIGGER` |
| `Event::take` | a read, which never waits | a query of the queue, which never waits |

An event is either signalled or not. Several signals before a take count as one.

The two systems differ in one respect. `epoll` can report each signal of an `eventfd` that nobody
reads. A queue of macOS reports only the first signal of another queue, until somebody takes it. The
event loop on macOS therefore takes each event before it runs the task
([`kernel_queue.rs`](../kiln-event-loop/src/kernel_queue.rs)).

On an Apple M4 with macOS 26.5.1, a signal takes 0.19 µs, and a take 0.10 µs. A take with a timeout
of zero, instead of the flag `KEVENT_FLAG_IMMEDIATE`, takes at least 12 µs if nothing is signalled.

The other crates still use the `eventfd` of `vmm-sys-util` on Linux.

| File | Content |
|---|---|
| [`src/lib.rs`](src/lib.rs) | `Event`, and tests that run on both systems |
| [`src/eventfd.rs`](src/eventfd.rs) | Linux |
| [`src/kernel_queue.rs`](src/kernel_queue.rs) | macOS |

Decision: [0261](../../docs/decisions/0261-hypervisor-independent-core.md), hypervisor-independent
core.
