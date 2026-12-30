# kiln-vhost

Interface to the vhost-net driver of the host kernel.

**Used by** `kiln-net`, `kiln-vmm` · **Uses** `kiln-virtio`, `kiln-memory` · **Linux only** ·
**`unsafe`** in `requests.rs`, for ioctls

## The problem

A VMM normally moves each network frame between guest memory and a tap device itself. For every
request of a client, one of its threads has to wake up, read the queue and issue system calls. The
driver vhost-net does the same work within the host kernel. A TCP request and its response then take
37.3 µs instead of 43.6 µs (medians of 5 runs with 1 vCPU on an Intel Pentium J5040, with the client
on the host).

## Background: vhost-net

**A virtio queue** is a list of buffers in guest memory. The device takes *descriptor chains* from
the *available ring*, and returns them in the *used ring*. The guest notifies the device of new
chains, and the device interrupts the guest for returned ones.

**vhost** is a kernel interface for the device side of such queues. A VMM opens `/dev/vhost-net`,
and describes the guest memory and a queue pair with ioctls. A kernel thread then serves the queues
directly. It runs in the address space of the VMM, whose memory contains that of the guest.

**Event file descriptors** connect the parts. KVM signals one (*ioeventfd*) when the guest writes to
the doorbell of a queue, and raises an interrupt when another one (*irqfd*) is signalled. Without
vhost-net, Kiln waits for the first, and raises the interrupts with requests to KVM. With it, the
kernel does both, and the VMM no longer takes part in the exchange:

```mermaid
flowchart LR
    G[guest] -- doorbell --> K[KVM] -- ioeventfd --> V[vhost-net thread]
    V <-- frames --> T[tap device]
    V -- irqfd --> K -- interrupt --> G
```

## How it works

| Function | Purpose |
|---|---|
| `VhostNet::open` | Opens the driver, and connects this process to it |
| `VhostFile::open`, `VhostFile::from_passed` | Opens the device file, or accepts one that a client has opened |
| `VhostFile::connect` | Makes this process the owner, starts the thread of the driver, and checks the virtio features |
| `VhostNet::start` | Describes the memory and both queues, and attaches them to a queue of a tap device |
| `VhostNet::update_memory` | Describes the memory again after a file was attached to it or detached from it. The kernel exchanges the memory table between two requests, so the queues need no stop. The files of the previous table stay mapped until then |
| `VhostNet::stop` | Detaches the queues, and returns their positions |

**The owner.** An open device file belongs to no process until `VHOST_SET_OWNER`. A client can
therefore open it for a confined process that cannot, such as the child of a fork. The owner is the
process that calls `VhostFile::connect` ([decision
0234](../../docs/decisions/0234-vhost-net-in-children-and-for-added-cards.md)).

**The positions** are the whole state of a queue pair. vhost-net returns every chain that it has
taken before it stops, so another implementation of the device can continue at the same position.
`kiln-net` uses this to alternate between the kernel and its own back end
([`kernel_service.rs`](../kiln-net/src/kernel_service.rs)).

**Polling.** After each event, the driver polls the queues and the tap device for up to 20 µs before
it sleeps. An answer within this time needs no wakeup. This reduced the median time of a TCP request
and its response from 48.2 to 37.0 µs (8 runs, Intel Pentium J5040). `VhostFile::connect` sets the
time ([decision 0216](../../docs/decisions/0216-polling-by-vhost-net.md)).

**Features.** The driver learns only the features that change the format of the queues: mergeable
receive buffers, indirect descriptors, event indexes and version 1. The offloads are a matter of the
tap device.

**Validation.** The kernel validates the descriptors of the guest against the memory table, and
signals an error event if one is invalid. This crate validates the addresses of the queues.

## How it fails

- **The host has no vhost-net, or denies access** (KILN-E0420). The VM does not start.
- **The guest breaks the protocol.** The kernel signals the error event. `kiln-net` then stops the
  kernel, and sets `DEVICE_NEEDS_RESET`.
- **The kernel refuses the queues**, for example because the queue of the tap device is detached.
  `kiln-net` logs a warning, and serves the pair itself.
- **The start fails after the kernel has accepted a queue** (`StartError::Returned`). The kernel may
  already have served some of its chains. The error therefore contains the positions of both queues
  after their detachment, at which `kiln-net` continues.
- **The kernel does not return the queues** after an error (`StartError::NotReturned`). Two threads
  must not serve the same queues, so `kiln-net` sets `DEVICE_NEEDS_RESET`. Each new session of the
  driver first tries to detach the queues again.
- **The process forks.** The connection belongs to the address space of the parent, so the kernel
  refuses requests of the child. The child must also close the file, which would keep the memory of
  the parent allocated. It needs a file of its own, without an owner.
- **The file has another owner already.** The kernel refuses the connection. The child of a fork
  then serves the card with `kiln-net`.

The driver has two limits that the caller must handle: it does not report which pages it writes, and
it cannot check whether memory is present. [Decision
0132](../../docs/decisions/0132-vhost-net-as-an-option.md) describes the solution.

## Compared with Firecracker and Cloud Hypervisor

Neither Firecracker 1.19.0 nor Cloud Hypervisor 55.0 supports vhost-net. Firecracker declined a
request for it (#3707). Cloud Hypervisor supports vhost-user, with which a separate process serves
the queues.

## Code map

| File | Contents |
|---|---|
| `lib.rs` | `VhostNet`: starts and stops the service of a queue pair |
| `device_file.rs` | `VhostFile`: an open device file without an owner |
| `driver.rs` | the requests for a queue pair, to the driver or to its simulation |
| `requests.rs` | the ioctls and their structures |
| `simulation.rs` | a driver for tests, whose start fails after the first queue |

## Tests

`cargo test -p kiln-vhost -p kiln-net` tests failed starts with a simulated driver, on Linux. The
real driver needs root and a tap device, so all other tests run on the lab host (`cargo xtask
test`):

- `crates/kiln-net/tests/vhost_service.rs`: changes between Kiln and the kernel, a pause, and an
  invalid descriptor;
- `crates/kiln-vmm/tests/linux_guests/vhost_network.rs`: a Linux guest with two queue pairs, its
  snapshots, restores and forks, and a card that is added to it;
- `forked_networks.rs` in the same directory, and `crates/kiln/tests/jail/main.rs`.

## Design decisions

- [0132](../../docs/decisions/0132-vhost-net-as-an-option.md): vhost-net as an option
- [0216](../../docs/decisions/0216-polling-by-vhost-net.md): polling by vhost-net
- [0234](../../docs/decisions/0234-vhost-net-in-children-and-for-added-cards.md): vhost-net in
  children and for added cards
- [0131](../../docs/decisions/0131-several-queue-pairs-for-networks.md): several queue pairs
