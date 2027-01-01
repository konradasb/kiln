# kiln-net

virtio-net device.

**Used by** `kiln-vmm`, `kiln-user-network` · **Uses** `kiln-virtio`, `kiln-memory`,
`kiln-event-loop`, `kiln-packet-filter`, `kiln-rate-limit`, `kiln-metadata`, `kiln-dhcp`,
`kiln-metrics`, `kiln-tap`, `kiln-vhost`, `kiln-units` · **Linux and macOS**, but tap devices
only on Linux · **no `unsafe`**

## The problem

A guest needs a network card, and every byte that it sends or receives passes through the VMM. The
VMM therefore sets the limit of the guest's throughput and adds to the latency of each request.
Medians of 30 interleaved runs on an AWS `m7i.metal-24xl` host, for a guest with 1 vCPU and 512 MiB,
over a tap device between the guest and its host:

| | Kiln | Firecracker 1.19, with PCI | Cloud Hypervisor 55 |
|---|---:|---:|---:|
| TCP, guest to host | 41.1 Gbit/s | 42.3 Gbit/s | 27.5 Gbit/s |
| TCP, host to guest | 57.8 Gbit/s | 53.3 Gbit/s | 39.3 Gbit/s |
| TCP request and response | 19.0 µs | 25.0 µs | 35.3 µs |

Kiln answers a request 24% sooner than Firecracker and receives 8% faster. Firecracker sends 3%
faster than Kiln without vhost-net. With vhost-net, Kiln sends 47.9 Gbit/s.
[BENCHMARKS.md](../../docs/BENCHMARKS.md) has the confidence intervals, the host and the method.

## Background: tap devices and offloads

**A tap device** is a network interface of the host whose cable ends in a process. A frame that the
host sends to the interface is read by the process from a file, and a frame that the process writes
to the file arrives at the host as if from the network. Bridges, routes and firewall rules treat a
tap device like any other interface. Creating one requires `CAP_NET_ADMIN`.

**A virtio queue** is a list of buffers in guest memory. The guest's driver adds *descriptor chains*
to the queue, each of which describes one or more buffers. The device fills or reads the buffers and
returns the chain. A virtio-net card has one queue for each direction. With `VIRTIO_NET_F_MQ`, it
has several such *queue pairs*, and a *control queue* in which the driver selects the number that it
uses. Linux uses one pair for each vCPU.

**Offloads** avoid work for each packet. An Ethernet frame usually carries 1500 bytes, and each
frame has a cost in the guest, the VMM and the host. Real network cards therefore accept TCP packets
of up to 64 KiB, and split them and compute the checksums in hardware. A packet between a guest and
its host never crosses a cable and needs neither. It is transferred as a whole, and a 12-byte
*virtio header* in front of it says which work has been left out. If the packet leaves the host
later, the host's kernel or its network card completes it.

**Mergeable receive buffers** (`VIRTIO_NET_F_MRG_RXBUF`) let one received frame span several chains.
Without them, a driver that accepts such large packets must supply 64 KiB for each frame, even for
one of 60 bytes.

## How it works

One task on a worker thread serves a queue pair. An event wakes the task up when the driver adds
chains or when the host has frames. A pass handles at most 64 frames in each direction, so that
other devices of the same worker get their turn.

```mermaid
flowchart LR
    TX[transmit queue] --> L1[rate limit] --> M{for the metadata service?}
    M -- no --> F[egress filter] --> LINK[link: tap device or passt]
    M -- yes --> S[metadata service] --> RX[receive queue]
    LINK --> L2[rate limit] --> RX
```

**Transmit.** The task passes the guest's buffers to the kernel with one `writev`, and Kiln makes no
copy. There is one exception: with an egress filter, the metadata service or a link to passt, the
task copies the first 60 bytes of a frame, inspects the copy and sends the copy. If a rule has a
domain name, the task copies up to 572 bytes of a DNS question. A guest that changes its memory
after the inspection therefore changes nothing.

**Receive.** The task takes chains from the queue before a frame arrives, enough for the largest
frame. One `readv` then reads a frame directly into guest memory. If the driver has supplied fewer
chains, the part of a frame that does not fit goes to an overflow buffer in Kiln:

```mermaid
flowchart TD
    A[prepare chains for the largest frame, 65,566 bytes] --> B[readv into the chains and the overflow buffer]
    B --> C{does the frame fit into the chains?}
    C -- yes --> D[return the chains, interrupt the guest]
    C -- no --> E{can the driver add more chains?}
    E -- yes --> F[wait, then copy the rest from the overflow buffer] --> D
    E -- no --> G[drop the frame and count it as lost]
```

Prepared chains go back to the queue when the VM is paused. The position in the queue is then the
only state, which keeps snapshots simple.

**The guest gets its buffers back early.** A pass publishes completed chains as soon as there are
96, and not only at its end. The guest then handles frames while Kiln receives further ones. This
raised the throughput to a guest from 26 to 30 Gbit/s on an Intel Pentium J5040 ([decision
0133](../../docs/decisions/0133-early-return-of-receive-buffers.md)).

**Small frames get a short buffer list.** The kernel validates all buffers of a `readv`, even if the
frame fills only the first. After 16 consecutive frames that fit into one chain, such as TCP
acknowledgements, Kiln therefore passes only the buffers of the first chain. The tail of a larger
frame goes to the overflow buffer, and Kiln copies it to the next chains ([decision
0215](../../docs/decisions/0215-short-buffer-lists-for-small-frames.md)).

**Polling.** A request and its response would wake the worker twice. The task therefore looks at the
transmit queue and the link for up to 50 µs after a frame, if frames have recently followed each
other within 100 µs. The median time of a TCP request and its response fell from 64.4 to 44.2 µs on
the same processor. An idle network is not polled ([decision
0165](../../docs/decisions/0165-queue-polling-for-networks.md)).

**Several queue pairs** let the vCPUs of a guest transfer data in parallel. Each pair has a task of
its own, and a queue of its own in the tap device. The tasks run on the threads of `io.workers`.

- The kernel distributes the frames for the guest among the queues of the tap device. The frames of
  one connection stay in one queue.
- The driver supplies buffers only in the pairs that it uses. All other queues of the tap device are
  therefore detached until the driver selects them.
- The task of the first pair also executes the commands in the control queue.
- The pairs share the rate limits, the egress filter and the metadata service.

A guest with 4 vCPUs received 73.4 Gbit/s over 4 connections with 4 pairs, and 28.7 Gbit/s with one.
Both numbers are medians of 5 runs of 2 s in a Linux VM on an Apple M4 with 8 CPUs
([decision 0131](../../docs/decisions/0131-several-queue-pairs-for-networks.md)).

**vhost-net** is an alternative to the task: a thread of the host kernel serves a queue pair. A TCP
request and its response then take 37.3 µs instead of 43.6 µs, but the guest receives 174,000
instead of 237,000 small datagrams per second (medians of 5 runs on an Intel Pentium J5040,
[decision 0216](../../docs/decisions/0216-polling-by-vhost-net.md)). The task remains, and can take
the queues back at any time:

```mermaid
stateDiagram-v2
    [*] --> Task
    Task --> Kernel: memory complete, writes not recorded
    Kernel --> Nobody: snapshot of the running VM, or an error
    Nobody --> Task: the task continues at the positions of the kernel
```

[`kiln-vhost`](../kiln-vhost/README.md) explains the interface of the kernel.

**Two kinds of link** connect the device to the host:

| | Tap device | Stream socket to [passt](https://passt.top) |
|---|---|---|
| Privileges | `CAP_NET_ADMIN` to create the device | none |
| Queue pairs | up to 64 | 1 |
| Offloads | checksum, TCP, and UDP on Linux 6.2 or later | none; an MTU of 65,520 bytes instead |
| Frame boundaries | kept by the kernel | a 4-byte length in front of each frame; 2 bytes on macOS |
| Link is full | the kernel drops the frame | the guest waits |
| TCP from the guest | 12.5 Gbit/s | 4.9 Gbit/s between stalls |

The last row comes from a script on an Intel Pentium J5040, with 3 runs each and the passt version
of January 2026 ([decision 0092](../../docs/decisions/0092-userspace-networking.md)). passt has to
terminate each connection of the guest and open a socket of its own.

On macOS, the stream leads to gvproxy instead of passt, and a tap device is not available. The two
programs use different formats for the length, and the module `prefix` contains that of each system
([decision 0264](../../docs/decisions/0264-userspace-networking-on-macos.md)).

**Optional functions** cost little when they are disabled:

- **Rate limits** leave the excess in the guest's queue or in the tap device, so nothing accumulates
  in Kiln. Compared with a build without this feature, guest-to-host throughput without a limit
  was 0.8% lower (13.48 instead of 13.59 Gbit/s, 30 runs each). The cause of that difference is not
  known.
- **The egress filter** drops frames to destinations that are not on an allowlist. With three
  entries, throughput was 12.99 instead of 13.15 Gbit/s (medians of 12 alternating runs of 2 s).
  That difference is within the noise, and a cost of up to 3% is possible.
- **The metadata service** answers at 169.254.169.254 from within the device. The host needs neither
  an address nor a server for it.

**Announcement.** After a live migration, switches still forward the frames for the guest to the old
host, until they receive a frame from the new one. The task of the first pair therefore sends five
RARP broadcast frames with the MAC address of the guest to the tap device, within 750 ms.

## How it fails

- **The tap device is missing or in use** (KILN-E0404, KILN-E0405). The VM does not start.
  [`kiln-tap`](../kiln-tap/README.md#how-it-fails) describes both cases.
- **The driver breaks the protocol**, for example with a buffer outside of RAM. The device sets
  `DEVICE_NEEDS_RESET` and transfers nothing until the driver resets it. Other devices and the VM
  continue.
- **The guest supplies no receive buffers.** Kiln stops reading, and the tap device drops frames
  once its own queue is full. The host counts these frames, not Kiln.
- **The kernel refuses to serve a queue pair** with vhost-net. Kiln logs a warning, and serves the
  pair itself.
- **The kernel refuses to return a queue pair** with vhost-net, and may still write to the guest
  memory. The device sets `DEVICE_NEEDS_RESET`, and snapshots and forks of the VM fail with
  KILN-E0903.
- **The VM is paused while a frame waits for more chains.** The frame is lost and counted. TCP sends
  it again.
- **passt or gvproxy exits or crashes.** The VM continues without a network until it is started again. A stall
  within passt is also possible: decision 0092 lists the observed ones.

## Compared with Firecracker and Cloud Hypervisor

This table describes Firecracker 1.19.0 and Cloud Hypervisor 55.0.

| | Kiln | Firecracker | Cloud Hypervisor |
|---|---|---|---|
| Queue pairs | up to 64 | 1 | several |
| Threads for queue pairs | configurable, one by default | one | one for each pair |
| TCP segmentation offload | yes, also with ECN | yes, without ECN | yes, also with ECN |
| UDP segmentation offload (USO) | yes | no | no |
| UDP fragmentation offload (UFO) | no | yes | yes |
| Mergeable receive buffers | yes | yes | no |
| Reads a frame when the driver has supplied | one chain | chains for 64 KiB, if mergeable | one chain |
| Missing tap device | refused | created, if privileged | created |
| Tap device in use | waits for up to 500 ms | fails | fails |
| Accepts an open tap device | yes | no | yes |
| Starts a userspace network stack | yes, passt | no | no |
| vhost-net | yes, optional | no | no |
| vhost-user backend | no | no | yes |
| Announcement after a migration | RARP from the device | no migration | RARP from the device, or ARP from the guest |
| Egress filter | yes | no | no |
| Metadata service | yes | yes | no |

- **Several queue pairs** have a thread each in Cloud Hypervisor. In Kiln, one thread can serve them
  all. With 4 vCPUs, 4 pairs and 4 connections, Kiln received 73.4 Gbit/s and Cloud Hypervisor
  19.6 Gbit/s, under the conditions of the measurement above.
- **Firecracker documents a race in its metadata service**: a guest can change the destination of a
  frame between the inspection and the transmission. Firecracker accepts this, because it does not
  filter frames. Kiln does filter them, and so copies what it inspects.
- **Without PCI, which is Firecracker's default**, its host-to-guest throughput was 15.4 instead of
  22.3 Gbit/s (30 runs).

## Code map

| File | Contents |
|---|---|
| `lib.rs` | `Network`: the device, its features and its registers |
| `queue_pairs.rs` | the number of queue pairs, and the pairs that the driver uses |
| `link.rs` | `Link`: a tap device ([`kiln-tap`](../kiln-tap)) or a stream, behind one interface |
| `frame_stream.rs` | frames on a stream socket, with partial reads and writes |
| `offloads.rs` | the mapping from virtio features to tap flags |
| `transmitter/offload_request.rs` | the validation of the virtio header of each frame from the guest |
| `announcement.rs` | the RARP frames after a migration |
| `task.rs` | the task of a worker, which serves a queue pair |
| `kernel_service.rs` | the change between the task and vhost-net |
| `receiver.rs` | the receive queue |
| `transmitter.rs` | the transmit queue |
| `transmitter/live_rules.rs` | the rules of the egress filter during a pass over the queue |
| `activity.rs` | counters of frames and bytes |
| `tests.rs` | tests of a device with several queue pairs |
| `test_queue.rs` | a driver for the unit tests |

## Tests

```bash
cargo test -p kiln-net     # on Linux; on macOS, only the tests of the stream
```

- Unit tests use a datagram socket in place of a tap device and a driver in place of a guest. They
  need no privileges.
- Property tests cover arbitrary receive chains, and a stream that is split at arbitrary offsets.
- `tests/vhost_service.rs` uses a real tap device and vhost-net. It needs root.
- The fuzz target is `fuzz/src/network.rs`: arbitrary queues over both kinds of link.
- Tests with real guests are in `crates/kiln-vmm/tests/linux_guests/`:
  - `multiqueue_network.rs`: a queue pair for each vCPU, before and after a restore;
  - `vhost_network.rs`: a card that the kernel serves, with its snapshots, restores and forks, and
    one that a running guest gets;
  - `network.rs`: transfers over TCP, and a tap device that a new process holds;
  - `automatic_network.rs`, `userspace_network.rs`, `passed_files.rs`: the origins of a link;
  - `rate_limits.rs`, `reach.rs`, `metadata.rs`: the optional functions;
  - `forked_networks.rs`: the networks of forked VMs;
  - `migration.rs`: a bridge that learns the new port of a migrated guest.

## Design decisions

- [0015](../../docs/decisions/0015-network-on-a-tap-device.md): the device, its queues and its
  offloads
- [0082](../../docs/decisions/0082-rate-limits.md): rate limits
- [0131](../../docs/decisions/0131-several-queue-pairs-for-networks.md): several queue pairs
- [0132](../../docs/decisions/0132-vhost-net-as-an-option.md): vhost-net as an option
- [0133](../../docs/decisions/0133-early-return-of-receive-buffers.md): the size of a batch of
  received frames
- [0165](../../docs/decisions/0165-queue-polling-for-networks.md): queue polling
- [0215](../../docs/decisions/0215-short-buffer-lists-for-small-frames.md): short buffer lists for
  small frames
- [0177](../../docs/decisions/0177-announcement-of-migrated-guests.md): the announcement after a
  migration
- [0089](../../docs/decisions/0089-what-a-guest-may-reach.md): the egress filter
- [0091](../../docs/decisions/0091-metadata.md): the metadata service
- [0092](../../docs/decisions/0092-userspace-networking.md): networks without privileges
- [0264](../../docs/decisions/0264-userspace-networking-on-macos.md): userspace networks on macOS
- [0093](../../docs/decisions/0093-file-descriptors-in-place-of-paths.md): tap devices opened by
  another process
