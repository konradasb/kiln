# kiln-balloon

virtio-balloon device, with free page reporting and hinting.

**Used by** `kiln-vmm` · **Uses** `kiln-virtio`, `kiln-memory`, `kiln-event-loop` · **Linux and macOS** ·
**No `unsafe`**

## The problem

The host gives a page of memory to a VM when the guest first uses it, and never gets it back: the
guest kernel does not tell anyone that it has freed a page. After a guest with 1 GiB of memory has
written and deleted a 600 MiB file, its VM process still occupies 683 MiB. Reclaiming the free
memory takes 28.5 ms and leaves 199 MiB (median of 5 VMs, 1 vCPU, by a script on an Intel Pentium
J5040).

## Background: three ways to return memory

A balloon is a driver in the guest that allocates memory in order not to use it. The host can then
discard the pages behind it. virtio-balloon has since gained two more mechanisms:

| Mechanism | Who starts it | What the guest names |
|---|---|---|
| Balloon | the host sets a size | pages that the driver has allocated; the guest has that much less memory |
| Free page reporting | the guest | free blocks, about 2 s after they were freed |
| Free page hinting | the host requests a run | all free blocks at once |

Discarding means `madvise(MADV_DONTNEED)`: the host takes the page, and the guest gets another one
when it next touches that address.

**A hint can be out of date.** In the first two mechanisms, the guest does not use a page before the
device has replied. During a hinting run, however, Linux takes hinted blocks back when it runs short
of memory, and does not tell the host. A host that discards such a block destroys data.

## How it works

The guest's driver sees two to five queues, depending on the features it accepts, and a register
block with the requested size, the actual size and the command ID of hinting. One task of a worker
thread serves all queues:

- **Inflate and reporting queues**: the task coalesces adjacent pages into ranges, and discards each
  range with one system call.
- **Deflate queue**: the task only replies. The guest gets new pages when it uses them.
- **Statistics queue**: the driver leaves a buffer in the queue. The task returns it when a client
  requests statistics, and the driver fills it in again. The client waits for at most 100 ms.
- **Hinting queue**: the task only collects the hints. `kiln-vmm` combines them with a log of
  written pages:

```mermaid
sequenceDiagram
    participant V as kiln-vmm
    participant B as balloon
    participant G as guest driver
    V->>V: start the log of written pages
    V->>B: request hints
    B->>G: new command ID, interrupt
    G->>B: command ID, free blocks, stop
    B->>V: ranges
    V->>V: pause the VM, read the log
    V->>V: discard hinted pages that are not in the log
    V->>B: end the run
    B->>G: done: the blocks are usable again
```

## How it fails

- **A page number or buffer lies outside of RAM**: the driver has broken the rules. The device sets
  `DEVICE_NEEDS_RESET` and ignores the driver until it resets the device.
- **The driver does not send statistics or hints**: the client gets no statistics after 100 ms, and
  `kiln-vmm` uses the hints that have arrived after 1 s.
- **The guest sends endless hints**: the device keeps at most 65,536 ranges, which is enough for
  256 GiB of memory without two adjacent blocks.
- **The guest does not cooperate**: it keeps all of its memory. A balloon is a request, not a limit.
  The enforced limit is virtio-mem, in `kiln-memory-hotplug`.

## Compared with Firecracker and Cloud Hypervisor

| | Kiln | Firecracker | Cloud Hypervisor |
|---|---|---|---|
| Free page reporting | yes | yes | yes |
| Statistics | on request | polled by a timer | reply to the previous request |
| Free page hinting | yes | developer preview | no |
| Hinted pages in use again | kept | can be lost, as documented | |

## Code map

| File | Contents |
|---|---|
| `lib.rs` | `Balloon`: the device, and its interface for `kiln-vmm` |
| `task.rs` | the task of the worker: which queue has which purpose |
| `page_list.rs` | lists of page numbers, coalesced into ranges |
| `statistics.rs` | the exchange of statistics between client and driver |
| `hinting.rs` | the state of a hinting run, and its hints |
| `registers.rs` | the register block |

## Tests

```bash
cargo test -p kiln-balloon     # on Linux or macOS
```

- Unit tests use a driver without a guest.
- The fuzz target is `fuzz/src/balloon.rs`: arbitrary queues and registers.
- Tests with real guests are in `crates/kiln-vmm/tests/linux_guests/balloon.rs` and `reclaim.rs`. A
  test of the race between hints and writes is in `crates/kiln-vmm/src/lifecycle/reclaim/tests.rs`.

## Design decisions

- [0083](../../docs/decisions/0083-balloon.md): the balloon, reporting and statistics
- [0100](../../docs/decisions/0100-free-page-hinting.md): free page hinting without data loss
