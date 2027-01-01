# kiln-pmem

virtio-pmem device: tells the guest where an image file is in its memory, and makes writes durable.

**Used by** `kiln-vmm` · **Uses** `kiln-virtio`, `kiln-memory`, `kiln-image`, `kiln-event-loop`,
`kiln-rate-limit`, `kiln-metrics` · **Linux and macOS** · **No `unsafe`**

## The problem

A guest that reads a file from a disk creates a second copy of it. The host has the image in its
page cache, and the guest copies the data to its own page cache. If 100 VMs use the same root file
system, the host stores the same program up to 101 times.

Four VMs that read the same 256 MiB file need 1,290 MiB with a disk and 590 MiB with a pmem device
(PSS of the VM processes with 512 MiB of guest memory, on an Intel Pentium J5040).

With virtio-pmem, the image is a range of guest memory, and the guest accesses the pages in the page
cache of the host directly. [The guide](../../docs/pmem.md) shows how to use such a device, and has
further measurements.

## Background

**Persistent memory.** Some servers have memory modules that keep their content without power. Linux
has a driver for them (`nd_pmem`), which provides the memory as a block device, `/dev/pmem0`.
virtio-pmem lets a VMM present a file as such a module.

**DAX.** By default, the guest still copies the data to its page cache. A file system that is
mounted with the option `dax` (direct access) omits the copy: a process of the guest that maps a
file accesses the memory of the device itself.

**Flushes.** A write to the memory reaches the page cache of the host. It is durable only after a
sync of the file, for which the guest needs the help of the host. This is the only request of the
device.

## How it works

```mermaid
sequenceDiagram
    participant P as Guest process
    participant K as Guest kernel
    participant D as kiln-pmem
    participant H as Page cache of the host
    P->>H: read or write, without a VM exit
    P->>K: fsync
    K->>D: flush request
    D->>H: fdatasync
    D->>K: success or error
```

`kiln-vmm` maps the image into the VM process and registers the mapping with KVM ([`kiln-memory`],
[`kiln-hypervisor`]). This crate contains only the virtio device:

- **Two registers** contain the address and the size of the range.
- **One queue** receives the flushes. The task first takes all waiting requests, and then serves
  them with a single sync, because one sync covers all earlier writes.
- **A rate limit** applies to the syncs, not to the requests. The device cannot limit reads and
  writes, because it does not see them. The limit can change while the guest runs.
- **Counters** report the completed syncs, the failed syncs and the time that the limit held flushes
  back.

[`kiln-memory`]: ../kiln-memory/README.md
[`kiln-hypervisor`]: ../kiln-hypervisor/README.md

A sync can take seconds on a slow disk. A writable device therefore has a worker thread of its own.
A read-only device answers a flush immediately, and shares the worker of other devices.

## How it fails

| Event | Result |
|---|---|
| The host cannot write | The waiting flushes fail, and the file system of the guest reports an I/O error. All later snapshots and migrations of the VM fail, and a stop reports the error |
| Unknown request type | The request fails |
| Request without space for the response | The device is broken until the driver resets it, and other devices continue |
| Another process truncates the image | The VM ends with KILN-E0517, within about 5 s ([0219](../../docs/decisions/0219-size-checks-of-mapped-files.md)). On a network file system or FUSE, the guest can hang instead, and the VM can be stopped. No other VM is affected |

## Compared with Firecracker and Cloud Hypervisor

| | Kiln | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---|---|---|
| Sync | `fdatasync`, one for all waiting requests | `msync`, one for all waiting requests | `fsync` for each request |
| Thread | separate for each writable device | the thread of all devices | separate for each device |
| Writable image without whole units of 2 MiB | refused | writes beyond the end are lost | refused |
| Lock on the image | yes | no | no |
| Rate limit | syncs | syncs, and the size of the file for each | no |

## Code map

| File | Contents |
|---|---|
| `lib.rs` | the device: its registers and its files |
| `flush_task.rs` | the task that serves the flushes |
| `request.rs` | requests and responses |
| `activity.rs` | the counters for the metrics |

**Tests.** `cargo test -p kiln-pmem` runs the device with a simulated driver. The tests with real
guests are in `pmem.rs` and `pmem_hotplug.rs` in `crates/kiln-vmm/tests/linux_guests`. The fuzz
target `pmem` sends arbitrary requests.

**Decisions.** [0140](../../docs/decisions/0140-virtio-pmem.md) virtio-pmem,
[0246](../../docs/decisions/0246-hotplug-of-pmem-devices.md) hotplug of pmem devices.
