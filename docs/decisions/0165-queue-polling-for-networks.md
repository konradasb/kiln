# 0165: Queue polling for networks

**Context.** Each TCP request of a guest and its response wake the network worker twice: at the
doorbell of the driver, and at the frame of the host. A wakeup takes several microseconds, and more
if the CPU was idle. On an AWS `m7i.metal-24xl` host, a request and its response took 29.7 µs with
Kiln and 25.6 µs with Firecracker 1.19.0 (medians of 30 runs, 26 December 2026). Disks already poll
their queue ([0123](0123-synchronous-disk-io-on-tmpfs-and-queue-polling.md)).

**Choice.** The network worker polls under the same rules as a disk.

- **The worker polls for up to 50 µs after a frame,** if at least 4 frames each arrived within
  100 µs of the previous one. It looks at the transmit queue and at the tap device. The driver sends
  no doorbells meanwhile.
- **Frames of both directions count,** because the next frame of an exchange usually has the
  opposite direction.
- **A poll without a frame ends the polling.** If it served fewer than 16 frames, the number of
  frames before the next attempt doubles, up to 4,096. An idle network therefore takes no CPU time.
- **There is no option,** as for disks.

**Evidence.** Lab host, 26 December 2026, 1 vCPU, 512 MiB, tap device. Medians of 8 interleaved runs
with `cargo xtask bench`:

| | Kiln | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---:|---:|---:|
| TCP request and response, µs | **43.9** | 58.8 | 65.9 |
| TCP, guest to host, Gbit/s | 13.4 | 13.6 | 11.7 |
| TCP, host to guest, Gbit/s | 29.3 | 26.8 | 23.1 |

On an AWS `m7i.metal-24xl` host, medians of 30 interleaved runs, a request and its response take
18.5 µs with Kiln, 24.9 µs with Firecracker and 36.9 µs with Cloud Hypervisor.

A direct comparison of the builds before and after the change, with 3 boots of 3 s each:

| | Before | After |
|---|---:|---:|
| Median time of a request and its response | 64.4 µs | 44.2 µs |
| Context switches of the worker for each request | 1.9 | 0.1 |
| CPU cycles of the worker for each request | 83,000 | 128,000 |
| CPU cycles of the vCPU for each request | 192,000 | 131,000 |

If the worker and the vCPU share one CPU, the driver cannot run during a poll. The polls then fail
and become rare. The median is 70.5 µs before the change and 71.4 µs after it (4 boots each).

**Consequences.**

- A guest that exchanges small messages without a pause occupies up to one host CPU with the network
  worker, in addition to the CPU of the vCPU.
- `Queue` users decide themselves when the driver sends notifications again:
  `ActiveQueue::serve_while` no longer requests them at the end of the queue.
