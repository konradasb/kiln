# kiln-migration

Protocol for the live migration of a VM: the messages between the source and the destination, and
the order in which the guest changes its host.

**Used by** `kiln-vmm` · **Uses** `kiln-snapshot` (records), `kiln-error-codes` ·
**No `unsafe`**

## The problem

An operator wants to empty a host for maintenance without a restart of its VMs. A snapshot can move
a VM, but the guest is stopped for the whole transfer: at 1 Gbit/s, 512 MiB take at least 4.3 s.
Clients of the guest run into timeouts.

A live migration copies the memory while the guest runs. A 512 MiB guest with 64 MiB of random data
moved in 1.03 s, and was paused for only 38 ms (medians of 7 migrations between two hosts with an
Intel Pentium J5040, over 1 Gbit/s Ethernet with mutual TLS).

The more difficult problem is the last step. Two hosts must agree on which of them runs the guest,
over a connection that can fail at any moment. If both run it, two guests write to the same disk
and destroy its file system. If neither does, the guest is lost.

## Background: precopy

A running guest changes its memory during the copy. *Precopy* therefore works in passes. The first
pass sends the whole memory. Each further pass sends the pages that the guest has written during the
previous one. KVM records these pages in a *dirty log*. A pass is usually shorter than the previous
one, because there is less to send. As soon as little is left, the source pauses the guest and sends
the rest with the state of the vCPUs and devices.

The alternative is *postcopy*: the guest moves first, and fetches its memory over the network. Its
pause does not depend on the write rate, but the guest is lost if the connection fails. This crate
implements precopy.

## The protocol

The source writes to the connection, and the destination answers on the same connection. Every
message is one line of JSON. Binary data of a stated length can follow the line.

```mermaid
sequenceDiagram
    participant S as Source
    participant D as Destination
    S->>D: kiln_migration with the counter frequency, outline
    D->>S: accepted
    loop while the guest runs
        S->>D: sectors, zero-sectors, sync
        D->>S: synced
        S->>D: pages, zeros
    end
    Note over S: pause
    S->>D: sectors, zero-sectors, pages, zeros, state, disk, data, end
    D->>S: received
    Note over S: unlocks the disk images
    S->>D: released
    Note over D: locks the images, resumes the guest
    D->>S: taken-over
    Note over S: removes its copy
```

- **The outline** contains the spec of the VM, the CPU as the guest knows it, and the layout of the
  memory. The destination checks its host and allocates the memory before it accepts.
- **The first message contains the frequency of the guest's time stamp counter or system counter,**
  which not every host can provide. Kiln 1.0 refuses an outline with an unknown field, but ignores
  such fields in the first message.
- **Zeros need no data.** In the first pass, the source omits pages of zeros. In later passes, it
  names them, because the destination may have old content.
- **A message has up to 128 parts of the memory.** After the first pass, the changed pages are often
  scattered, and one message transfers many of them.
- **Overlays that the user wants to copy arrive between the pages,** as `sectors` with at most 1 MiB
  in each message. Sectors of zeros are always named, because they hide the content of the base.
  `sync` makes the sectors durable while the guest still runs. The source sends these messages only
  if the outline lists the overlays. Kiln 1.0 refuses such an outline.
- **Temporary overlays arrive after the state,** as `disk` and `data`.
- **There is no checksum.** The connection is a Unix socket, or TLS, which authenticates every
  record. The lengths in the messages detect a truncated migration.
- **The type of the VM is its state in the protocol.** `DepartingVm` becomes `SentVm`, and
  `ArrivingVm` becomes `TakenVm`. Only a `TakenVm` lets the destination run the guest, and only
  `released` creates one. An early start of the guest therefore does not compile.

This crate neither opens connections nor accesses guest memory. `kiln-vmm` provides both, and
decides when the passes end. The content of the memory does not pass through this crate either:
`kiln-vmm` lets the kernel copy it directly between the guest memory and the socket.

## How it fails

| Moment of the failure | Guest |
|---|---|
| Before `released` | continues on the source |
| After `released`, with the reply `failed` | continues on the source. The destination has given up the disk images |
| After `released`, without a reply | unknown to the source, which returns `Handover::Unknown` and keeps its paused copy |

The third case cannot be avoided: no protocol lets two hosts agree with certainty over a connection
that can lose the last message. In this case, the source therefore never resumes the guest on its
own.

Each side treats the other as untrusted. Lengths are limited, positions are checked, and memory is
allocated only for data that has arrived. A malformed message is an error, not a panic.

## Comparison

| | Kiln | Firecracker 1.19 | Cloud Hypervisor 55 |
|---|---|---|---|
| Live migration | precopy | no | precopy, and experimental postcopy |
| Messages | JSON lines with binary data | — | binary requests with a fixed header |
| Integrity of the contents | TLS | — | TLS |
| Several connections | no | — | yes |
| Local disk contents | overlays | — | no |
| Connection | opened by the client | — | opened by the VMM |

## Files

| File | Content |
|---|---|
| `lib.rs` | the version of the protocol, and the errors |
| `message.rs` | the messages of both sides |
| `source.rs` | the source: `DepartingVm`, `SentVm`, `Handover` |
| `destination.rs` | the destination: `ArrivingVm`, `TakenVm`, and the trait `MigrationSink` for the contents |
| `tests.rs` | both sides over a socket pair, with lost connections and truncated messages |

The fuzz target `migration` sends arbitrary messages to the destination. The tests in
`crates/kiln-vmm/tests/linux_guests/migration.rs` migrate real guests.

```sh
cargo test -p kiln-migration
```

## Decisions

- [0175](../../docs/decisions/0175-live-migration-by-precopy.md): precopy, the handover, and the
  open connection from the client
- [0178](../../docs/decisions/0178-direct-transfer-of-migrated-memory.md): the transfer without copies
  and without a checksum
- [0179](../../docs/decisions/0179-vm-creation-before-the-migration-pause.md): the creation of the VM
  before the pause
- [0244](../../docs/decisions/0244-counter-frequency-in-the-first-migration-message.md): the counter
  frequency in the first message
- [0107](../../docs/decisions/0107-live-memory-copy-for-snapshots.md): the passes over the memory
- [0097](../../docs/decisions/0097-snapshot-streams.md): the records
