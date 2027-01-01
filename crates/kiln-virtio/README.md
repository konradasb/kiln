# kiln-virtio

virtio core: virtqueues, device model and PCI transport.

**Used by** all virtio devices of Kiln and by `kiln-vmm` · **Uses** `kiln-pci`, `kiln-hypervisor`,
`kiln-memory`, `kiln-interrupts`, `kiln-event-loop`, `kiln-units` · **Linux only** ·
**No `unsafe`**

## The problem

A guest and its VMM exchange disk requests, network packets and other data. Emulating the registers
of a physical device is slow, because each register access stops the vCPU.

virtio replaces most register accesses with queues in shared memory. The remaining cost depends on
how the two sides signal each other. Firecracker 1.19.0 supports two variants, so the same VMM shows
the difference:

| 4k random read | virtio over MMIO | virtio over PCI |
|---|---:|---:|
| Queue depth 1 | 18,304 IOPS | 33,981 IOPS |
| Queue depth 32 | 61,345 IOPS | 95,044 IOPS |

(Medians of 6 runs on an Intel Pentium J5040, with a disk in host memory.)

Over MMIO, the driver accesses two registers after each interrupt. Over PCI, it accesses none.
`kiln-virtio` therefore implements only PCI.

This crate contains everything that the devices have in common. A device crate, such as
`kiln-block`, implements only what is specific to its type. The smallest one, `kiln-entropy`, has 56
lines of code. [Writing a device](../../docs/writing-a-device.md) describes the parts of a new
device.

## Background: virtio

virtio is a standard for devices that exist only in virtual machines. The guest contains the
**driver**, and the VMM implements the **device**. They share three mechanisms.

**Virtqueues.** A virtqueue consists of three arrays in guest memory:

```text
descriptor table           available ring          used ring
(written by the driver)    (written by the driver) (written by the device)
┌───┬──────────────────┐   ┌─────────────────┐     ┌──────────────────────────┐
│ 0 │ address, length ─┼─┐ │ index: 2        │     │ index: 1                 │
│ 1 │ address, length ◄┼─┘ │ chain 0         │     │ chain 0, 512 B written   │
│ 2 │ address, length  │   │ chain 2         │     │                          │
└───┴──────────────────┘   └─────────────────┘     └──────────────────────────┘
```

A *descriptor* refers to one buffer. A request is a *chain* of descriptors: first buffers that the
device reads, then buffers that the device writes. The driver adds the first descriptor of the chain
to the *available ring*. After the request, the device adds the chain to the *used ring*.

**Notifications.** The driver notifies the device by a write to a register, the *doorbell*. The
device notifies the driver by an interrupt. Both are expensive compared with a memory access, so
each side can state whether it needs a notification. With *event indexes*, a side names the exact
chain about which it wants to be notified.

**Registers.** The driver uses registers to find the device type, select features and configure the
queues. This happens once per boot. Over PCI, the registers are in a BAR, a range of guest physical
addresses.

KVM knows nothing of virtio, but provides a mechanism for notifications without an exit to the VMM:
an *ioeventfd* converts a write to an address into an event. In the other direction, a thread of the
VMM asks KVM to deliver an interrupt message.

## How it works

```mermaid
flowchart LR
    subgraph guest
        driver
        memory["virtqueues<br>in guest memory"]
    end
    subgraph vm["VM process"]
        front["front end<br>PciTransport"]
        back["back end<br>Device, in a worker thread"]
    end
    driver <--> memory <--> back
    driver -->|"registers, VM exit"| front
    driver -->|"doorbell, ioeventfd"| back
    back -->|"MSI-X message"| driver
    front <-->|"ownership of the queues"| back
```

**Two halves.** The front end implements the registers. The back end processes the requests. Once
the driver is ready, the front end hands the queues to the back end. From then on, requests do not
involve the front end or a vCPU thread.

**Ownership of the queues.** A queue has one owner at any time. To pause or reset a device, the
front end requests the queues back. The back end takes no further requests, waits for those in
flight and then returns the queues. Only a paused transport has a state that can be saved. Code that
saves a device with requests in flight does not compile.

```text
             driver ready                 pause requested
  idle ───────────────────► running ─────────────────────► pausing
   ▲                         │   ▲                            │ queues returned
   │ queues returned         │   │ resume                     ▼
   └────────── resetting ◄───┘   └───────────────────────── paused ──► state
                    reset by the driver
```

The state of a queue at rest is a single number, its position. All chains before this position are
complete. A back end can also return open chains that the next session repeats, such as the flushes
of a disk. The queue then writes their heads to the last entries of the available ring before its
position, and moves the position before them
([0222](../../docs/decisions/0222-open-flushes-at-rest.md)).

**Resets.** A request in flight can take a long time, so no vCPU waits until the end of a reset. The
status register instead keeps its value until the back end has returned the queues. The driver polls
the register until its value is zero, as the specification requires. Linux sleeps for one or two
timer ticks between two reads, which is up to 20 ms. An idle back end returns its queues as soon as
its thread runs, so each read waits for them for up to 1 ms.

**Restore.** Every transport is constructed from a state, even that of a new VM. A boot therefore
uses the same code as a restore. After a restore, each queue receives one additional interrupt,
because an interrupt may have been in flight when the snapshot was created. The device also checks
each queue once without a notification.

**Doorbells.** Each queue has a doorbell address in the BAR, and the doorbells move with the BAR.
KVM takes about 0.1 ms to add or remove one, for two reasons relevant to latency:

- A pause leaves the doorbells registered, because no vCPU runs that could write to them.
- A restored guest runs before its doorbells are registered. Until then, a doorbell write exits to
  the VMM, which signals the same event.

**Polling.** A device that waits needs a doorbell write, which is a VM exit, and a wakeup of its
thread. Disk and network devices therefore poll their queue for up to 50 µs after a request. They
poll only after at least 4 consecutive requests that arrived within 100 µs of the previous one. A
poll without a request ends the polling. If the device has polled for fewer than 16 requests until
then, the number of requests before the next attempt doubles, up to 4,096. An idle device therefore
takes no CPU time, and a device that shares a CPU with the vCPU stops polling.

**Interrupt coalescing.** An interrupt for each request takes up to a third of the CPU time of a
busy guest. A disk device therefore holds completed requests while more of them follow, and
publishes up to 15 with one interrupt. A driver that waits for its last request must not be delayed,
so the number is adaptive: it rises while batches fill up, and falls if no request follows for 30 µs
in two successive batches. No request is held for longer than 100 µs.

**Batches on a shared CPU.** The device normally polls the queue while it holds a batch. If the
device and the vCPU share a CPU, the driver cannot run during the poll, and no batch fills up. The
device therefore also tries to sleep for 50 µs at a time, and keeps the method that fills batches.
While it sleeps, it polls for one batch in 65, and so detects when the driver has its own CPU again.
On one CPU, this raises 4 KiB random reads at queue depth 32 from 40,548 to 86,942 IOPS
([0146](../../docs/decisions/0146-disk-batches-on-a-shared-cpu.md)).

## How it fails

The guest can write anything to its queues and registers, at any time and from several vCPUs. Values
in guest memory are copied before validation, and only the copy is used.

| Cause | Result |
|---|---|
| Invalid queue: size not a power of two, misaligned, outside RAM | The device does not start, and sets the status bit `DEVICE_NEEDS_RESET`. |
| Invalid chain: cyclic, longer than the queue, 4 GiB or more in total, wrong buffer order | The device stops and sets `DEVICE_NEEDS_RESET`. Other devices and the VM continue. |
| Available index decreases, or exceeds the size of the queue | The same. This limit also bounds the work of a device between two published results. |
| Unsupported features selected | The device rejects the selection by clearing `FEATURES_OK`. |
| Queue configuration changed while the device runs | The write is ignored. |
| The host lacks a resource for a session, such as a file descriptor | The device waits with its queues at rest. Another attempt follows every second ([0272](../../docs/decisions/0272-devices-without-host-resources.md)). |
| A pause is cancelled, and a blocked worker returns its queues late | The device waits in the same way. The cancellation takes at most 50 ms longer ([0235](../../docs/decisions/0235-pauses-that-wait-for-memory.md)). |
| Two devices at the same address | The doorbells of the second device are not registered. Its notifications exit to the VMM and are slower. |
| Request in flight does not complete | A pause returns after its time limit. The caller can wait again or cancel the pause. |
| Saved state of a different device, for example of a disk with another size | The restore fails before the guest runs. |

## Compared with Firecracker and Cloud Hypervisor

| | Kiln | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---|---|---|
| Transport | PCI | MMIO by default, PCI with `--enable-pci` | PCI |
| Queue implementation | own | own | `virtio-queue` crate |
| Queue format | split | split | split |
| Event indexes | all devices | block, network, vsock | block, network, vhost-user |
| Indirect descriptors | all devices | no | block, vhost-user |
| Invalid available index | the device needs a reset | the VMM process exits | an error is logged, and no chain is taken |
| Verification of the queue | property tests, fuzzing, model checking of the memory barriers | Kani proofs | tests of `virtio-queue`, fuzzing of the devices |

Firecracker exits deliberately: a guest that violates the protocol in this way may be malicious.
Kiln stops only the device, because a defective driver is another possible cause and the check
already bounds the work.

## Code map

| File | Contents |
|---|---|
| `queue.rs` | the device side of a virtqueue |
| `layout.rs`, `descriptor.rs` | the memory layout of queues and descriptors |
| `chain.rs` | the buffers of a request, as one byte sequence |
| `coalescing.rs` | the number of completed requests for each interrupt |
| `polling.rs` | the decision between polling a queue and waiting |
| `active_queue.rs` | a queue with its events, as served by a device |
| `device.rs` | the `Device` trait and the device types |
| `network_queues.rs` | the roles of the queues of a network card, and the commands of its control queue |
| `session_runner.rs` | the start and stop of a device in worker threads, as one task or one task for each queue |
| `session_runner/common_end.rs` | the common end of all tasks of a session, so that a stop can be cancelled |
| `session_runner/request_task.rs` | the task of a device that answers each request at once |
| `returning_queues.rs` | the queues that a stopping device returns |
| `waiting_devices.rs` | the devices that wait for a resource of the host |
| `front_end.rs`, `front_end/registers.rs` | the ownership of the queues, and the common registers |
| `driver_signal.rs` | the interrupt for configuration changes and errors |
| `pci_transport.rs` | the PCI function with its BAR, and the saved state |
| `pci_transport/register_map.rs`, `doorbells.rs` | the layout of the BAR, and the doorbells |
| `memory.rs` | the guest memory and the memory barrier of a queue, which the models replace |
| `synchronization.rs` | the primitives for shared state, which the concurrency models replace |
| `driver.rs` | the driver side of a queue, for tests (feature `driver`) |
| `device_under_test.rs` | a device connected to a driver, for tests (feature `driver`) |

[`kiln-pci`](../kiln-pci) contains the PCI bus and MSI-X, and
[`kiln-event-loop`](../kiln-event-loop) contains the worker threads.

## Tests

```bash
cargo test -p kiln-virtio      # Linux only
cargo xtask fuzz virtqueue
cargo xtask prove
RUSTFLAGS="--cfg loom" cargo test -p kiln-virtio --test '*_model'
```

- The tests use the driver side of this crate, and access the transport only through PCI.
- Property tests write random values to the queues and registers.
- The fuzz target `virtqueue` does the same with a queue. The fuzz targets of the devices use the
  same driver.
- The modules `proofs` prove with Kani that the device accesses only the validated parts of a queue,
  for every size and position, and that the parts of a chain of three buffers are exactly its bytes.
  Further proofs cover the descriptors, indirect tables and indexes of a guest that writes any
  values at any time.
- The models in `tests/notification_model` check the memory barriers with
  [loom](https://github.com/tokio-rs/loom), also on a Mac. They run the code of `queue.rs` and
  `driver.rs` in every order of the memory accesses that the C11 memory model allows, except load
  buffering:
  - `the_barriers_of_both_sides_prevent_a_lost_interrupt` and
    `the_barriers_of_both_sides_prevent_a_lost_notification` cover one race each, with event indexes
    and with flags. They also check that a notification can be lost without the barrier of either
    side.
  - `no_notification_is_lost_between_driver_and_device` covers two rounds in which both sides sleep,
    with at most three preemptions.
- The models in `tests/common_end_model.rs` stop a session with up to three tasks, and cancel the
  stop at any time. The cancellation finds either all tasks or none, and no task waits forever.
- The model in `tests/waiting_devices_model.rs` starts two devices on a host that lacks a resource for
  the first attempts. No waiting device is forgotten.

## Decisions

- [0009](../../docs/decisions/0009-state-and-queue-ownership.md): ownership of the queues, and
  construction from a state
- [0044](../../docs/decisions/0044-virtio-over-pci-only.md): PCI as the only transport, with the
  measurements above
- [0272](../../docs/decisions/0272-devices-without-host-resources.md): devices that wait for a
  resource of the host
