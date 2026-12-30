# kiln-entropy

virtio-rng device.

**Used by** `kiln-vmm` · **Uses** `kiln-virtio`, `kiln-event-loop`, `kiln-memory` · **Linux and macOS** ·
**No `unsafe`**

## The problem

Cryptographic keys and session tokens need unpredictable random numbers. A VM has few sources of its
own: no keyboard, no disk with varying latency, and the same devices as every other VM.

Clones make this worse. All VMs that are restored or forked from one state start with identical
random number generators, and would generate identical keys. The host's kernel has a good generator,
and this device makes it available to the guest.

## Background: the generator of Linux

**The kernel generator.** Linux collects entropy from hardware and mixes it into a pool. Programs
receive the output of a cipher that is seeded from this pool, through `getrandom` or `/dev/urandom`.

**virtio-rng** is the simplest virtio device. The driver places empty buffers in a queue, and the
device fills them with random bytes. A Linux guest reads from it at boot and periodically
afterwards, and mixes the bytes into its pool.

**VMGenID** is the second half of the solution for clones. It tells the guest that it is a copy.
Linux then reseeds its generator at once instead of at the next periodic read. `kiln-identity`
implements it.

## How it works

A request takes three steps:

1. The task on a worker thread takes a request from the queue.
2. It calls `getrandom` for up to 4,096 bytes. Linux guests request about 64.
3. It writes the bytes to the buffers of the guest, and returns the number of bytes.

**Bounded work.** The guest chooses the size of its buffers. A response is limited to 4,096 bytes,
which virtio permits, and the task lets other devices run after 16 requests. A guest therefore
cannot occupy the thread or allocate memory of the host.

**No state.** The device stores nothing between requests, so a snapshot contains only the position
in the queue. Every clone receives different bytes.

## How it fails

- **The driver violates the protocol,** for example with a buffer outside guest memory. The device
  reports this in its status register, and ignores the driver until it resets the device.
- **The host's generator is not ready,** which is possible only shortly after the boot of the host.
  The request returns zero bytes, and the guest repeats it.

## Compared with Firecracker and Cloud Hypervisor

This table describes Firecracker 1.19.0 and Cloud Hypervisor 55.0.

| | Kiln | Firecracker | Cloud Hypervisor |
|---|---|---|---|
| Source | `getrandom` | generator of a cryptographic library in the VMM (`aws-lc-rs`) | a file, `/dev/urandom` by default |
| Maximum response | 4 KiB | 64 KiB | size of the buffer |
| Rate limit | no | optional | no |

Kiln has no generator in its own process. After a live fork, the state of such a generator would be
the same in parent and child.

## Code map

| File | Contents |
|---|---|
| `lib.rs` | `Entropy`, the virtio device, and the function that answers a request |
| `tests.rs` | a driver that uses the device |

This crate is the example in [Writing a device](../../docs/writing-a-device.md).

## Tests

```bash
cargo test -p kiln-entropy    # on Linux or macOS
```

The tests drive the device through its queue, as a guest does. They cover oversized and empty
buffers, thousands of requests, and a driver that violates the protocol. The tests of `kiln-vmm`
check that restored and forked guests have different random numbers.

## Design decisions

- [0056](../../docs/decisions/0056-how-a-guest-learns-that-it-is-a-copy.md): how a guest learns that
  it is a copy
- [0134](../../docs/decisions/0134-device-framework.md): the device framework, with this device as
  the example
