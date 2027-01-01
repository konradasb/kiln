# kiln-vhost-user

vhost-user front end, for devices in other processes.

**Used by** `kiln-vmm` · **Uses** `kiln-virtio`, `kiln-memory`, `kiln-event-loop`,
`kiln-unix-socket`, `kiln-confinement` · **Linux only** · **no `unsafe`**

## The problem

Storage stacks and virtual switches such as SPDK and Open vSwitch run in their own processes. A VMM
that wants to use them would have to copy every request between the guest and a socket. With
vhost-user, the other process serves the queues of the guest directly, and the VMM takes no part in
a request.

The interface has a cost. With `qemu-storage-daemon` as the other process, a guest reads 24,600
blocks of 4 KiB per second from a file in the page cache, at queue depth 1. Kiln's own disk reads
44,100 to 44,900 (3 runs of 2 s on an Intel Pentium J5040). vhost-user is therefore for devices that
Kiln does not have, not for disk images.

## Background: vhost-user

**A virtio queue** is a list of buffers in guest memory. The device takes *descriptor chains* from
the *available ring*, and returns them in the *used ring*.

**The front end** is the VMM. It shows the device to the guest: its PCI registers, its features and
its configuration space. **The back end** is the process that implements the device. The two
exchange messages over a Unix socket. Such a message can carry open files.

**Three kinds of files** make the back end independent of the VMM:

- *The guest memory* is a file in memory (*memfd*), which the back end maps too.
- *An event for notifications.* KVM signals it when the guest writes to the doorbell of a queue
  (*ioeventfd*).
- *An event for interrupts.* The back end signals it, and KVM interrupts the guest (*irqfd*).

```mermaid
flowchart LR
    G[guest] -- doorbell --> K[KVM] -- ioeventfd --> B[back end]
    B -- irqfd --> K -- interrupt --> G
    G <-- shared memory --> B
    V[Kiln] <-. messages: start, stop, configuration .-> B
```

## How it works

`VhostUser` is a virtio device like any other of Kiln. When the driver starts the device, its worker
passes the queues to the back end:

```mermaid
sequenceDiagram
    participant K as Kiln
    participant B as back end
    Note over K,B: VhostUser::connect, before the VM starts
    K->>B: GET_FEATURES, GET_PROTOCOL_FEATURES, GET_QUEUE_NUM
    K->>B: GET_CONFIG
    Note over K,B: the driver has started the device
    K->>B: SET_FEATURES, SET_MEM_TABLE (memfd)
    K->>B: SET_INFLIGHT_FD (record of the requests in flight)
    K->>B: for each queue: size, position, addresses, both events
    K->>B: SET_VRING_ENABLE, for the queues that the driver uses
    Note over B: serves the queues
    Note over K,B: pause, reset or stop
    K->>B: GET_VRING_BASE
    B->>K: position of the queue, after the last request
```

**The state of a queue is its position**, the index of the next chain to take. A back end completes
all requests before it reports the position. Another back end can continue there, in this VM or in a
restored one.

**The addresses in the messages are not those of Kiln.** The protocol identifies a queue by
addresses in the process of the front end. They are only looked up in the memory table, which the
front end sends too. Kiln sends the guest address plus 2^44, so the back end learns nothing about
Kiln's address space.

**Changes of the guest memory.** The table contains the whole range for
[hotplugged memory](../kiln-memory-hotplug/README.md) from the start, so a resize sends nothing. The
image of a [pmem device](../kiln-pmem/README.md) is guest memory too. When the VM receives or loses
such a device, the front end sends a complete new table, also while the back end serves the queues.
The session compares versions: each change of the memory has a number, and the caller waits until the
back end has replaced the table of its number. A lost back end is not waited for, because the next
one receives the newest table at once.

**The write log.** A snapshot of a running guest must know which pages have changed since their
copy. KVM logs the writes of the guest, but not those of a back end. A back end can log them itself,
in a file with one bit for each page, which it shares with Kiln
([`kiln-memory`](../kiln-memory/README.md)). The log starts and ends while the back end serves the
queues:

```mermaid
sequenceDiagram
    participant K as Kiln
    participant B as back end
    K->>B: SET_LOG_BASE (memfd)
    K->>B: SET_FEATURES with VHOST_F_LOG_ALL
    K->>B: SET_VRING_ADDR for each queue, with the log of the used ring
    Note over B: logs each write
    K->>K: clear the log, copy the memory
    K->>B: SET_FEATURES, SET_VRING_ADDR without the log
```

The change has a number, like one of the memory table, and the caller waits in the same way. If the
back end receives a new memory table while its log is active, all pages count as written. The same
applies at the end of a loss, when the next back end is connected or the queues are at rest, because
a back end that only did not respond in time may have written until then.

**The state of a back end.** For a disk, the positions of the queues are the whole state. The back
end of a file system also knows which files the guest has open. Kiln cannot interpret this state,
but can request it for a snapshot, after the back end has returned all queues:

```mermaid
sequenceDiagram
    participant K as Kiln
    participant B as back end
    K->>B: SET_DEVICE_STATE_FD (save, one of two connected sockets)
    B->>K: the state, over the sockets
    K->>B: CHECK_DEVICE_STATE
    B->>K: success
```

A restore sends the state to a new back end in the same way, before the device starts. The state is
limited in size, and its transfer in time.

**Features.** The guest is offered what the back end supports, except for features that need the
front end, such as writes to the configuration space. Kiln itself provides the configuration space
of a network card, because most back ends for networks have none.

**Queue pairs of a network card.** With several pairs, the card has a *control queue*, in which the
driver selects the number of pairs that it uses. The back end does not know this queue. The worker
executes the commands, and enables or disables the queues of the pairs in the back end. While the
back end is lost, the worker stores the selection for the next one, so the driver does not wait.

**Reconnection.** The worker watches the socket. After the end of the connection, it connects every
100 ms, and repeats all messages above. What the old back end had done is known as follows:

| Situation | Continues at |
|---|---|
| All requests were returned | the index of the used ring |
| The device is a network card, which returns chains in order | the index of the used ring |
| Both back ends support the record of requests in flight | the record. The new back end repeats the requests in it |
| None of these | nowhere: the device sets `DEVICE_NEEDS_RESET`, because a request could be lost or executed twice |

**Added devices.** The process of a running VM may not connect to a socket. For a device that a
client adds, `VhostUser::with_passed_back_end` receives the open connection of the client, and the
whole handshake has a time limit of 5 s. For a later connection, the process that also creates the
[`io_uring` instances of disks](../kiln-block/README.md) connects by the name of the socket in its
open directory.

**Each device has a thread of its own.** An exchange of messages can take until the back end has
completed all requests, and must not delay other devices.

## How it fails

- **No back end listens, or it lacks a feature** (KILN-E0421). The VM is not created.
- **The back end exits or hangs.** The requests of the guest wait for a new one. A message has a
  time limit of 10 s, after which the connection counts as lost.
- **A lost back end keeps its connection open.** Except for network cards, Kiln waits for the end of
  this connection before it connects to a new back end. Both would otherwise execute the same
  requests, and a late write of the old one could replace newer data.
- **The new back end listens, but does not answer yet.** Kiln keeps the connection and waits for up to
  10 s, then connects again. A reset of the device or a cancellation of a pause waits for at most
  100 ms of this time.
- **Eight lost back ends keep their connections open.** Kiln connects to no new one until one of them
  closes its connection, because each occupies a file of the VM process.
- **The back end violates the protocol.** Kiln closes the connection, logs the violation, and
  connects again. The maximum size of a message is 1 KiB, and a back end that sends requests without
  a pause cannot occupy the thread.
- **The new back end lacks a feature that the guest uses.** Kiln waits for another one.
- **The driver resets the device, or the VM stops, without a back end.** The requests in flight are
  dropped. A pause of the VM waits instead, because its guest expects a reply.
- **The back end cannot save its state, or the state is too large.** The snapshot fails, and the
  device continues. If the back end does not reply at all, Kiln connects again.
- **The back end writes to the wrong guest memory.** Kiln cannot detect this.

## Compared with Firecracker and Cloud Hypervisor

| | Kiln | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---|---|---|
| Devices | 9 types | disks | disks, network cards, file systems, and others by their ID |
| Reconnection | yes | no | yes |
| Record of requests in flight | yes | no | yes |
| Device reset by the guest | yes | no | yes |
| Snapshots | yes, with the state of the back end | no | yes, with the state of the back end |
| Back end learns addresses of the VMM | no | yes | yes |
| Queue pairs of a network card | up to 32 | — | yes |
| Hotplug | yes, with `memory.shared` | yes | yes |
| Write log for snapshots of a running guest and for migration | yes | no | yes |

## Code map

| File | Contents |
|---|---|
| `device.rs` | `VhostUser`: the virtio device |
| `device/shared.rs` | the state that the device shares with its session, and the checks of a new back end |
| `session.rs` | the task that starts, stops and replaces the back end |
| `session/continuation.rs` | the position of the queues and the write log after the loss of a back end |
| `back_end.rs` | the sequences of messages for the handshake, the start and the stop |
| `device_state.rs` | the transfer of the state of a back end |
| `connection.rs` | requests in both directions, their replies and results |
| `transfer.rs` | the transfer of a whole message until a deadline |
| `message.rs` | the layout of each message |
| `queue_pairs.rs` | the queue pairs of a network card, and the number that the driver has selected |
| `memory_table.rs` | the guest memory as the protocol describes it |
| `memory_updates.rs` | the versions of the memory table and the write log that the back end uses |
| `synchronization.rs` | the primitives for shared state, which the concurrency model replaces |
| `back_end_socket.rs` | the ways to connect to a back end |
| `kinds.rs` | what differs between the device types |
| `error.rs` | `BackEndError` |
| `test_back_end.rs`, `test_back_end/` | a back end for tests, with the feature `back-end` |

## Tests

- `src/tests.rs` and `src/tests/` run the device against a back end in another thread. It holds
  requests, exits, changes its registers, and violates the protocol.
- `crates/kiln-vmm/tests/linux_guests/vhost_user_memory.rs` adds memory and pmem devices to a guest
  with a back end.
- `crates/kiln-vmm/tests/linux_guests/vhost_user_log.rs` saves, reclaims and migrates a guest while a
  back end writes to its memory.
- `crates/kiln-vmm/tests/linux_guests/vhost_user_state.rs` restores and migrates a guest whose back
  end has state.
- `crates/kiln-vmm/tests/linux_guests/vhost_user_hotplug.rs` adds devices to a guest, restarts their
  back ends, and removes the devices.
- `crates/kiln-vmm/tests/linux_guests/vhost_user.rs` boots Linux with such a back end, and with
  passt.
- `tests/memory_updates_model.rs` checks with [loom](https://github.com/tokio-rs/loom) that no back
  end uses the guest memory without a change after the wait for it, also if the back end starts or
  stops at the same time.
- The fuzz target `vhost_user` connects the device to a back end with arbitrary replies.

```bash
cargo xtask test
cargo xtask fuzz vhost_user
RUSTFLAGS="--cfg loom" cargo test -p kiln-vhost-user --test memory_updates_model
```

## Design decisions

- [0139](../../docs/decisions/0139-vhost-user-devices.md): vhost-user devices
- [0248](../../docs/decisions/0248-queue-pairs-of-vhost-user-network-cards.md): queue pairs of
  network cards
- [0249](../../docs/decisions/0249-hotplug-of-vhost-user-devices.md): hotplug, and changes of the
  guest memory
- [0250](../../docs/decisions/0250-write-log-of-vhost-user-back-ends.md): the write log
- [0251](../../docs/decisions/0251-state-of-vhost-user-back-ends.md): the state of back ends
- [0132](../../docs/decisions/0132-vhost-net-as-an-option.md): vhost-net, the same division of work
  with the host kernel
