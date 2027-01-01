# kiln-rate-limit

Rate limiter for the bandwidth and operations of a device.

**Used by** `kiln-block`, `kiln-net`, `kiln-vmm`, `kiln-pmem` · **Uses** `kiln-units` · **Any
operating system** · **No `unsafe`**

## The problem

One guest can saturate a disk or a network that it shares with other guests. A limit per device
prevents that, and is useful only if it is accurate:

| Limit | Measured bandwidth | Deviation |
|---:|---:|---:|
| 10 MiB/s | 9.998 MiB/s | -0.02% |
| 100 MiB/s | 99.997 MiB/s | less than 0.01% |
| 500 MiB/s | 500.264 MiB/s | +0.05% |

A guest with 1 vCPU sent TCP to its host as fast as the limit allowed. Each value is one run of 8 s
on an Intel Pentium J5040, measured with the byte counter of the tap device by a script outside the
benchmark harness.

## Background: token buckets and timers

**Token bucket.** Most rate limiters count tokens. A bucket holds tokens up to its capacity, and
refills at the configured rate. An operation takes one token for each byte, and waits if the bucket
has too few. The capacity is the *burst*: the amount that is allowed at once after an idle period.

**Waiting.** A device thread cannot sleep while it waits, because it also serves other events, such
as a request to pause the VM. The usual solution is a *timerfd*, a file descriptor that becomes
readable at a set time. The thread waits for it together with its other events.

**Late wake-ups.** Linux wakes a thread some microseconds to milliseconds after the requested time.
A limiter without a burst loses that time on each wait, and stays below its rate.

## How it works

A limiter stores one number for each rate: the time up to which all usage is paid for.

```text
rate: 100 MiB/s, burst: 10 ms (1 MiB)

              the next operation may begin
              |        paid up to
              v        v
 -------------+--------+--------------> time
              |<-10 ms->|

 a write of 2 MiB moves both marks 20 ms to the right
```

- **An operation advances the time** by its size divided by the rate.
- **The next operation may begin** once that time is reached, or one burst earlier.
- **After an idle period,** the time lies in the past. The next operation starts from the present,
  so an idle period never permits more than one burst.

This is equivalent to a token bucket whose level may become negative, but has three advantages:

- **No refill.** Nothing needs to run periodically, and one atomic number per rate is the entire
  state. Several device threads share a limiter without a lock.
- **The size may be unknown in advance.** A network device learns the size of a frame only when it
  receives the frame. It charges the frame afterwards.
- **No special case for large operations.** An operation larger than the burst begins like any
  other, and the next one waits for longer.

`RateLimits` combines the limiters of one queue: its own, and optionally that of a group of devices.
Each limiter has a rate for bytes and one for operations. The strictest of the four rates applies.

```mermaid
sequenceDiagram
    participant T as device task
    participant L as RateLimits
    participant E as event loop
    T->>L: paused_until()
    L-->>T: now
    T->>T: serve a request
    T->>L: spend(size)
    T->>L: paused_until()
    L-->>T: in 3 ms
    T->>E: paused until then
    Note over E: waits for events for at most 3 ms
    E->>T: continue
```

**No timer.** A paused task returns the end of its pause to the event loop, which uses it as the
timeout of its next wait. This needs no file descriptor and no additional system call.

**The burst** is 100 ms worth of the rate by default. Its minimum is 5 ms, which compensates for
late wake-ups.

**A device without a limit** has a limiter too, because a limit can be set while the VM runs. It
costs two reads of memory before and after each operation, or four in a group. The clock is not
read.

## How it fails

- **An operation exceeds the limit.** Nothing is lost for disks and for frames from the guest: they
  wait in the guest's queue. Frames for the guest wait in the tap device, which drops frames when it
  is full. The console drops its oldest output. No data waits inside Kiln, so a limited VM can be
  paused, snapshotted and forked at any time.
- **The limit changes during a pause.** The new limit starts without any usage. A debt at 1 byte per
  second could otherwise last for years. The device is woken up, so that the pause ends at once.
- **Two threads use a shared limiter at the same time.** Both may begin an operation before either
  is charged. Both are charged in full, so the group exceeds its burst by at most one operation for
  each thread, and the average rate stays exact.
- **The arithmetic would overflow.** The time saturates. The task then checks again after an hour.

`throttled()` returns the total time of all pauses. Kiln exports it as
`kiln_disk_throttled_seconds_total`, `kiln_pmem_throttled_seconds_total` and
`kiln_network_throttled_seconds_total`.

## Compared with Firecracker and Cloud Hypervisor

This table describes Firecracker 1.19.0 and Cloud Hypervisor 55.0.

| | Kiln | Firecracker | Cloud Hypervisor |
|---|---|---|---|
| Method | time up to which usage is paid for | token bucket | token bucket |
| Wait after an operation was refused | until the operation is allowed | 100 ms, by a timerfd | 100 ms, by a timerfd |
| Limited devices | disks, networks, console, syncs of pmem devices | disks, networks, pmem, RNG, serial output | disks, networks |
| Limit for a group of devices | disks and networks, without a thread | no | disks, with one thread per group |
| Change while the VM runs | yes | yes | no |
| One-time burst after the start | no, but the limit of a running VM can change | yes | yes |
| Separate peak rate during a burst | no | no | yes |

The other two compute the refill on each attempt. They use the timer only after they have refused an
operation, or have allowed one larger than the bucket. In the second case the timer runs for as long
as the refill takes.

## Code map

| File | Contents |
|---|---|
| `lib.rs` | `Rate`, `RateLimit`, `RateLimiter`, and `RateLimits` for one queue |
| `budget.rs` | the usage of one rate |
| `synchronization.rs` | the primitives for shared state, which the concurrency models replace |
| `throttled_time.rs` | the total time of all pauses |

`crates/kiln-vmm/src/machine/rate_limits.rs` creates the limiters from the spec of a VM. The tasks
of `kiln-block` and `kiln-net` apply them.

## Tests

```bash
cargo test -p kiln-rate-limit
RUSTFLAGS="--cfg loom" cargo test -p kiln-rate-limit --test budget_model
```

- A property test performs operations of arbitrary sizes at arbitrary rates for 4 s of simulated
  time, with wake-ups up to 4 ms late. The total never exceeds the rate and the burst, and is at
  most 2% and two operations below the rate.
- `tests/budget_model.rs` checks with [loom](https://github.com/tokio-rs/loom) that no queue keeps a
  charge at the previous rate when the rate changes during the charge.
- Other tests cover shared limiters, changes of a limit, and overflow.
- `crates/kiln-vmm/tests/linux_guests/rate_limits.rs` limits the disks and networks of a real guest.

## Design decisions

- [0082](../../docs/decisions/0082-rate-limits.md): the method, the default burst and the console
