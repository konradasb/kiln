# kiln-block

virtio-blk device for disk images and overlays.

**Runs in** the VM process, on a worker thread · **`unsafe`** in the modules that pass
addresses to the kernel, such as `ring.rs`, `ring/bounce.rs` and `system_calls.rs`

## The problem

A guest reads and writes its disk through the VMM, which must meet four requirements at once:

- **Isolation.** The guest controls every request. No request may reach another file, or memory
  outside the guest.
- **Durability.** If a flush of the guest succeeds, its data must survive a power failure of the
  host.
- **Concurrency.** One worker thread serves all devices of a VM, so it must never wait for the
  storage.
- **Copies of a running disk.** Snapshots and forks need a consistent disk, while the guest should
  pause for milliseconds.

The current throughput is:

| Guest I/O, medians of 30 runs | Kiln | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---:|---:|---:|
| 4 KiB random read, queue depth 1 | **126,638 IOPS** | 76,352 IOPS | 55,025 IOPS |
| 4 KiB random write, queue depth 1 | **120,375 IOPS** | 71,668 IOPS | 53,834 IOPS |
| 4 KiB random read, queue depth 32 | **460,433 IOPS** | 306,507 IOPS | 179,161 IOPS |
| 4 KiB random write, queue depth 32 | **415,931 IOPS** | 276,740 IOPS | 183,630 IOPS |

(Kiln 1.0.0, AWS `m7i.metal-24xl` with an Intel Xeon Platinum 8488C, 1 vCPU, one queue, `fio` with
direct I/O in the guest, disk images on a tmpfs: [results](../../docs/benchmarks/aws-intel.md).)
Such a disk measures the cost of the VMM, not the speed of a drive.

## Background: disk I/O on Linux

**Page cache.** A normal write only copies the data into memory of the host kernel, which writes it
to the storage later. A *sync* (`fdatasync`) waits until the data is durable.

**virtio-blk.** The guest driver places a request in a shared queue. A request is a chain of
buffers:

```text
┌──────────────────────┬───────────────────────────┬────────┐
│ header, 16 bytes     │ data                      │ status │
│ operation and sector │ a multiple of 512 bytes   │ 1 byte │
└──────────────────────┴───────────────────────────┴────────┘
  driver → device        either direction            device → driver
```

The operations are read, write, flush, discard, write-zeroes and the query of the serial number.
[`kiln-virtio`](../kiln-virtio/README.md) explains queues and chains.

**io_uring** is a Linux interface for asynchronous I/O. A process writes requests to a ring in
shared memory, and reads the completions from a second ring. A single thread can thereby have many
requests in flight.

io_uring has a drawback for sandboxes: a seccomp filter examines system calls, but not the requests
in a ring. Without further measures, a compromised thread could open files through a ring although
its filter forbids `openat`. Kiln restricts each ring to reads, writes, flushes and read-ahead of
the files of one disk (`IORING_REGISTER_RESTRICTIONS`), and no confined thread can create a ring.

## How it works

```mermaid
flowchart LR
    driver["guest driver"] -->|virtqueue| task["block task,<br>on a worker thread"]
    task -->|io_uring| kernel["host kernel"]
    kernel --> files["base, overlay,<br>layers"]
    kernel <-->|data, without a copy in Kiln| memory["guest memory"]
```

1. The task takes a chain from the queue and validates it: the operation, the range of sectors and
   every buffer.
2. It submits the request to the kernel, with the addresses of the guest's buffers. The kernel
   transfers the data directly between the file and guest memory.
3. At the completion, the task writes the status, and returns the chain to the driver.

**Large requests.** The memory of a guest program is usually scattered over physical memory, so a
large request needs a buffer for each 4 KiB page. `VIRTIO_BLK_F_SEG_MAX` tells the driver that a
request can have 254 buffers, which is also the maximum of Linux. Without this feature, Linux sends
a request for each buffer:

| 512 KiB from 128 scattered pages, queue depth 8 | Requests | Read | Write |
|---|---:|---:|---:|
| With `VIRTIO_BLK_F_SEG_MAX` | 1 | 4,427 MiB/s | 2,246 MiB/s |
| Without | 128 | 1,684 MiB/s | 1,492 MiB/s |

(Medians of 10 interleaved runs, Intel Pentium J5040, 1 vCPU, `fio` with direct I/O, disk image on a
tmpfs.) Firecracker 1.19.0 does not offer the feature.

Requests complete in any order. In one turn, the task accepts up to 64 requests before it yields to
other devices.

**Restricted rings.** Each queue of a disk has its own ring. It is created before the seccomp
filters are installed, and only for the files of this disk. The kernel then refuses every other
file, and every operation except reads, writes, syncs, `fallocate` and `fadvise`.

**Files in memory.** A tmpfs does not support non-blocking requests, so io_uring passes each of them
to a kernel thread. The switch to this thread takes longer than the copy of a small request. For a
file on a tmpfs, the task therefore calls `preadv` and `pwritev` itself, for at most 1 MiB in one
turn. The task shares reads of more than 64 KiB with the kernel thread: up to two of them are in
io_uring, and the task executes the others at the same time.

**Small writes.** Many file systems, such as ext4, also need a kernel thread for each buffered write
in io_uring. The task therefore executes writes of up to 32 KiB itself, which copies them to the
page cache of the host. Such a write can wait for the storage, for example if the host has too many
modified pages. The disk therefore has a worker thread that no other device uses. After a write of
more than 5 ms, the kernel receives all writes for ten times as long, so that reads continue.

**Direct I/O.** On request, a disk bypasses the page cache of the host. The kernel then transfers
the data between the storage and guest memory, but only for aligned requests. The task passes all
others through an aligned buffer, in steps of at most 64 KiB:

```mermaid
flowchart LR
    request["request"] --> check{"aligned?"}
    check -->|yes| kernel["host kernel"]
    check -->|no| buffer["aligned buffer"]
    buffer --> kernel
```

If the blocks of the storage are larger than a sector, a write of a part of a block first reads the
block. Another write to the same block waits until the end of the first, also in another queue. Each
queue has at most 16 buffers, and further unaligned requests wait for one.
[`kiln-direct-io`](../kiln-direct-io/README.md) explains the alignment.

**Hosts without io_uring.** Some hosts forbid io_uring, for example in containers. The task then
executes every request itself, and waits for the storage. Each queue therefore has its own thread.
Small requests to the page cache are as fast as with io_uring. Requests to the storage are slower at
high queue depth, because the task executes one at a time.

**Polling.** After a request, the task polls the queue for up to 50 µs while the driver sends its
requests in quick succession. The driver then needs no notification, and the task does not sleep.
[`kiln-virtio`](../kiln-virtio/README.md) describes the conditions.

**Interrupts.** The task publishes up to 15 completed requests with one interrupt, if the driver has
that many in flight. [`kiln-virtio`](../kiln-virtio/README.md) describes how it finds the number.

**Flushes.** A flush becomes an `fdatasync`. If the driver does not support flushes, it assumes that
every completed write is durable. Kiln then makes each write durable before its completion. A disk
has one sync at a time, for the waiting flushes of all its queues, because Linux reports lost data
to only one sync. If it fails, all flushes fail that the driver has submitted until then.

**Overlays.** With an overlay, the base never changes. A read may alternate between the overlay, the
frozen layers and the base. The task reads one part after another. If a part has waited for the
storage, the task announces the later ones to the kernel, which reads them at the same time. A write
goes to the overlay, and is entered in the overlay's map after its completion. The disk can be
larger than the base. Kiln then answers a read beyond the end of the base itself, with zeros: at
most 4 MiB in one turn, so that a guest cannot delay its other devices.
[`kiln-overlay`](../kiln-overlay/README.md) describes the format.

**Images in other formats.** The base can be a qcow2, VHD, VHDX or VMDK image, whose sectors are at
arbitrary positions in one or more files. [`kiln-image-formats`](../kiln-image-formats/README.md)
reads the tables of the image at the start. Before each read of the base, the task looks up the
position in memory, and submits the same request as for a raw image. The task itself decompresses
compressed clusters, at most 4 MiB in one turn, so such a disk has its own worker thread. Raw disks
skip all of this.

**Discard and write-zeroes.** A guest reports sectors without useful content, and Kiln punches a
hole in the file, which frees the storage. On an overlay, the hole of a write-zeroes request hides
the base. A discard affects only sectors that the overlay contains, so it never makes the overlay
larger.

**Several queues.** A disk can have a queue for each vCPU. Each queue has its own task and ring, and
the tasks can share a worker thread or use several. They share the files, the rate limits and the
map of the overlay. A flush must cover the completed writes of all queues, so one task commits the
overlay for the waiting flushes of every queue, and then wakes the other tasks.

**Forks.** A fork freezes the overlay into a layer, and the parent and the child each receive a new
overlay:

```mermaid
sequenceDiagram
    participant P as Parent VM
    participant C as Child VM
    participant S as Settler process
    Note over P: paused
    P->>P: freeze the overlay
    P->>C: fork, with the layer and a new overlay
    P->>S: fork
    Note over P,C: both run, reads and writes complete
    P->>P: a flush waits
    S->>S: sync the layer
    S-->>P: the layer is durable
    S-->>C: the layer is durable
    Note over P: the flush completes
```

The sync can take a long time on a slow disk, so a separate process does it. Only flushes wait for
it.

**Migrations.** A migration can copy an overlay to another host in several passes, while the guest
runs. The overlay logs each write after its completion, and the next pass copies its sectors again.
Unlike for a snapshot, no write waits for the copy, because the other host needs only the last
content. The other host syncs the new file after every 32 MiB, so that the last sync before the
start of the guest is short. A failed migration removes the file.

**Open flushes.** A flush of an overlay does not delay a fork or a snapshot. The device returns the
flush to the queue, and the parent, the child or the restored VM repeats it. The guest does not
notice this. A sync in flight continues, and the device waits for its result before the next commit.

A disk can have 16 layers. A client can merge the lowest ones into a new file while the guest runs.
The device then replaces them with this file during a pause, after a check of its content ID. The
client cannot read former temporary overlays, because they have no path, and their maps are only in
the memory of the VM processes. A thread of the VM therefore merges these layers into a file of the
client.

**Disk servers.** A program of the user can fetch the base and the layers on demand. The task then
checks before each read of such a file whether its pieces have arrived. It sets a read of missing
pieces aside, and continues with other requests. Writes go to the overlay, and never wait for the
server. A pause of the VM waits for these reads. The header and the map of a layer are fetched
before the VM exists, because every request needs them.
[`kiln-served-image`](../kiln-served-image/README.md) maintains one connection for each file.

**Snapshots.** The guest is paused while Kiln records which sectors to copy. It continues during the
copy itself. If a write would replace a sector that is not copied yet, the device holds the write,
and the copy continues with exactly this sector. A step of the copy is 1 MiB, so the write waits for
a few steps at most. Reads never wait.

**Locks.** Two VMs that write to the same image destroy its file system. The crate
[`kiln-image`](../kiln-image/README.md) therefore locks every file: exclusively for a writer, and
shared for readers. For a disk that is added to a running VM, Kiln tries a lock only once, because
the thread also serves the clients of the VM.

**Resizing.** Kiln can extend a raw image while the guest runs, and notifies the driver of the new
capacity. Kiln never truncates an image, because an incorrect unit in a request would destroy data.

### The ring server

A forkable VM and a VM with hotplug need rings after their confinement, for the disks of a child and
for new disks. A separate process creates them, so that no filter of the VM process has to allow
`io_uring_setup`:

```mermaid
sequenceDiagram
    participant C as control thread
    participant K as kernel
    participant S as ring server
    C->>S: files of the disk, over a Unix socket
    C->>K: io_uring_setup
    K->>S: the call, instead of its execution
    S->>K: create a ring, restrict it to the files
    S->>K: answer the call with this ring
    K-->>C: ring
    C->>K: map the memory of the ring
```

The kernel feature is `SECCOMP_RET_USER_NOTIF`. The server is forked from the VM process before the
guest memory exists, and has a filter of its own. It also serves all children of the VM, each over a
connection of its own. For these connections, the server raises its limit of open files to 16,384,
or to the hard limit if that is lower. It reserves up to 384 of them for messages and requests. A
child of the first VM can use at most half of the others, together with its own descendants, so that
it cannot exclude the other children. A random token in the message and in the first argument
connects a call with its request. If a container already has such a filter, the kernel refuses a
second one, and new disks use synchronous system calls
([0214](../../docs/decisions/0214-rings-from-another-process.md)).

The server ends when the last VM of the family has ended. It notices this by the end of the
connections, or by the kernel's report that no thread has the filter any more
([0289](../../docs/decisions/0289-end-of-helper-processes.md)).

`close` can wait for storage that does not respond: NFS writes back data, and FUSE asks its server.
The server must meanwhile serve the other VMs, so it closes the files of a request through an
io_uring of its own, which can do nothing else. The kernel then waits in a thread of its own
([0273](../../docs/decisions/0273-file-ends-in-the-ring-server.md)).

The server also connects to the disk server of a disk that was added to a running VM, after a
restart of the disk server. The filter of the VM process does not allow `connect`, because it could
not restrict the path. The VM process sends the open directory of the socket and the name of the
socket, and receives the connection
([0228](../../docs/decisions/0228-hotplug-of-served-disks.md)). In the same way, the server connects
to the back end of a [vhost-user device](../kiln-vhost-user/README.md) that was added to a running
VM. These back ends have sockets of the type `SOCK_STREAM`, like most programs. The server connects
to them only if the guest memory is shared, because no such device can be added otherwise
([0249](../../docs/decisions/0249-hotplug-of-vhost-user-devices.md)).

## How it fails

| Event | Result |
|---|---|
| Invalid request, for example beyond the end of the disk | I/O error for this request, which the metrics count separately from errors of the host |
| Chain without a status byte | The device is broken until the driver resets it, and other devices continue |
| Discard that the storage does not support | "Unsupported" for this request, and nothing changes |
| I/O error of the host | I/O error in the guest, and a warning in the log |
| Server of a network block device disconnects | I/O errors in the guest, and the VM continues to run |
| Another process truncates the image | I/O error for requests beyond the new end |
| Failed sync of an overlay | All later flushes and snapshots fail, because data may be lost, and so do a stop of the VM and a removal of the disk. This includes a sync that was in flight during a fork or a snapshot |
| Failed write of the host from its page cache to an overlay, in the background | The next flush fails, and so do all later ones. A snapshot or a migration that copies the overlay fails at the end of the copy, because it may have read older data |
| Failed flush of a raw disk | All flushes in flight fail, in all queues. Later ones can succeed. All later snapshots and migrations of the VM fail, and a stop reports the error |
| Failed sync of a raw disk by a snapshot or a migration | All later snapshots and migrations of the VM fail until it is started again. If the guest shares the open file, its flushes fail too |
| End of the settler process before its sync | Flushes of the parent and the children fail, as do snapshots and migrations of their disks |
| Migration to a host that has a file with the name of the copied overlay | The migration fails, and the file is unchanged |
| Damaged compressed cluster in an image | I/O error for reads of this cluster, and a warning in the log |
| Disk server that does not deliver a piece within the timeout | I/O error in the guest, or a stop of the VM, as configured |
| Direct I/O on a file system without support for it | The VM is not created |
| Disk in use by another VM | The VM is not created |
| Host without `io_uring` | The disk uses synchronous system calls |
| Ring server that ends | New disks and forks of VMs with disks fail, and existing disks continue. A disk that was added with a disk server cannot connect to it again, nor can a vhost-user device that was added. No shared directory can be added either |
| Ring server with too many open files | It closes the connection of the new child, whose fork fails if it has disks. Other VMs continue |

Linux reports a write error only once for each open file. A snapshot therefore syncs a writable disk
through a second descriptor. Otherwise, the snapshot could consume an error that the guest's next
flush must report. Kiln cannot open a second one for a disk that is added to a running VM, so a
failed sync of the snapshot is recorded, and the flush reports it. The settler uses this descriptor too, if a sync was in flight during the fork.

## Comparison

| | Kiln | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---|---|---|
| I/O interface | io_uring, and synchronous for small writes and for small requests to a tmpfs; else synchronous, with a thread for each queue | synchronous (default), or io_uring in developer preview | io_uring, else AIO, else synchronous |
| Page cache of the host | used by default, optional direct I/O | always used | used by default, optional direct I/O |
| Flush support | always | off by default (`Unsafe`), optional (`Writeback`) | yes |
| Image formats | raw; qcow2, VHD, VHDX and VMDK as read-only bases; overlays | raw | raw, qcow2, VHD, VHDX, VMDK |
| Copy-on-write over a shared base | overlay with a sector bitmap | no | qcow2 with a backing file |
| Image from a program on demand | disk server | no; vhost-user back end | no; vhost-user back end |
| Lock on the image | file lock, and an exclusive claim of block devices | no | file lock |
| Disk contents in a snapshot | yes, full or incremental | no | no |
| Online resize | yes, also with an overlay | yes, by the path of a changed file | yes, except qcow2 with a backing file |
| Several queues | yes, on any number of threads | yes, a thread for each queue | yes, a thread for each queue |
| Discard | for each writable disk | optional, only with synchronous I/O | optional |
| Write-zeroes | for each writable disk | no | yes |

## Map

| File | Contents |
|---|---|
| `lib.rs` | The device: its queues, registers, rate limits and size |
| `device_overlay.rs` | The overlay of the device in forks, snapshots and migrations |
| `configuration.rs` | The features and the configuration registers |
| `task.rs`, `task/served_queue.rs`, `task/queue_sources.rs` | The task that serves a queue, the queue with its requests in flight, and the events that wake up the task |
| `joint_flushes.rs`, `task/flushes.rs`, `durable_requests.rs` | The joint syncs of a raw disk, their use by a queue, and the requests that wait for a sync or a commit |
| `synchronization.rs` | The primitives for shared state, which the concurrency models replace |
| `fetching.rs` | Reads that wait for a disk server |
| `formatted_image.rs`, `formatted_reads.rs` | Images in other formats, and the redirection of reads to their files |
| `converting.rs` | Conversion of such an image to a raw one |
| `request.rs`, `request/demand.rs` | Execution and completion of requests, and their parsing and validation |
| `request/location.rs` | The location of the data in the files of a disk |
| `request/parts_ahead.rs` | The announcement of the later parts of a read |
| `ring.rs`, `ring/operation.rs` | Requests in flight, and their operations |
| `ring/direct_requests.rs`, `ring/bounce.rs` | Requests to a disk with direct I/O, and transfers through an aligned buffer |
| `block_order.rs` | The order of writes from several queues to the same block |
| `linux.rs`, `macos.rs` | The system calls that differ between the systems |
| `linux/rings/kernel_queues.rs`, `linux/rings/entry.rs` | The memory of a ring, and the entry of a request |
| `linux/rings/disk_ring.rs` | Creation of a ring that is restricted to the files of a disk |
| `linux/rings/ring_supply.rs`, `linux/rings/ring_server.rs` | The source of rings, and the process that creates them for a confined VM |
| `linux/rings/ring_server/socket_connection.rs` | Connections to disk servers for a confined VM |
| `socket_types.rs` | The types of these connections |
| `macos/rings.rs` | The absence of rings, so that the task executes all requests itself |
| `io_method.rs` | The choice between io_uring and synchronous system calls |
| `memory_files.rs` | The division of requests to files on a tmpfs between the task and the kernel |
| `slow_writes.rs` | The reaction to writes that wait for the storage |
| `system_calls.rs` | Requests that the task executes itself |
| `disk.rs`, `disk/opening.rs`, `disk/layering.rs`, `storage.rs`, `spare_queues.rs` | The files of a disk, and a disk with its rings |
| `disk_file.rs` | The choice of the file of a disk for a request |
| `layer_files.rs` | The files of frozen layers |
| `disk_error.rs` | The errors |
| `overlaid.rs`, `overlay_file.rs`, `overlay_file/open_file.rs` | Requests to a disk with an overlay, and the file of an overlay |
| `overlay_file/layering.rs` | The layers below an overlay, and the overlay as a layer |
| `settling.rs` | Durability of a layer after a fork |
| `disk/parts.rs`, `overlay_file/shared_file.rs` | On macOS, a disk for the child of a fork, which does not inherit it |
| `saving.rs`, `copy_guard.rs`, `copying.rs` | Copies for snapshots |
| `disk_transfer.rs`, `received_overlay.rs` | The source and the destination of an overlay that a migration copies |
| `new_file.rs` | Creation of merged and converted files |
| `disk_source.rs` | Reads of the files of a disk for both kinds of copies |
| `disk_writer.rs` | Durability of a disk before a snapshot |
| `merging.rs` | Merge of several layers into one |
| `activity.rs` | I/O statistics |

**Tests.** `cargo test -p kiln-block` runs the device with a simulated driver. A property test
compares a disk with an array in memory, for arbitrary requests and buffers. The tests require Linux
with io_uring. Tests with real guests are in `crates/kiln-vmm/tests/linux_guests`. The fuzz targets
`block` and `direct_block` send arbitrary requests to a disk with and without the page cache.
`cargo xtask prove` proves with Kani that no request leaves its disk, and that each operation of the
kernel is within the data of its file, also after a partial transfer.

The models in `tests/joint_flushes_model` run the code of the joint flushes for up to three queues
with [loom](https://github.com/tokio-rs/loom), also on a Mac. Loom tries every order of the accesses
to shared state with at most three preemptions, or two with three queues. No flush from before a
failure succeeds, and no queue waits forever, also if the queue with the sync violates the protocol,
after a stop, with a new driver, and while the VMM syncs the same open file. The models also show that they find a missing wakeup, a weaker
memory ordering, and answers that the driver receives too late.

`tests/copy_guard_model.rs` does the same for the copy of a disk for a snapshot while up to three
queues write to it. No write changes a sector before its copy, and each held write continues after
the copy. `tests/block_order_model.rs` has up to three queues write to different sectors of the same
blocks. No write is lost, and no queue waits forever for a block.

```bash
RUSTFLAGS="--cfg loom" cargo test -p kiln-block --test '*_model'
```

**Decisions.** [0014](../../docs/decisions/0014-raw-disks.md) raw disks,
[0062](../../docs/decisions/0062-overlays-for-disks.md) overlays,
[0063](../../docs/decisions/0063-disks-that-fork-with-their-vm.md) and
[0064](../../docs/decisions/0064-a-fork-does-not-wait-for-the-storage.md) forks,
[0222](../../docs/decisions/0222-open-flushes-at-rest.md) open flushes,
[0065](../../docs/decisions/0065-overlays-that-go-away-with-their-vm.md) temporary overlays,
[0166](../../docs/decisions/0166-merged-layers-for-a-running-vm.md) and
[0230](../../docs/decisions/0230-merge-of-layers-without-a-path.md) merged layers,
[0066](../../docs/decisions/0066-disks-in-snapshots.md) and
[0106](../../docs/decisions/0106-disk-copy-during-guest-execution.md) snapshots,
[0254](../../docs/decisions/0254-migration-of-persistent-overlays.md) migrations,
[0085](../../docs/decisions/0085-disks-that-change-their-size.md) and
[0120](../../docs/decisions/0120-disks-larger-than-their-image.md) resizing,
[0123](../../docs/decisions/0123-synchronous-disk-io-on-tmpfs-and-queue-polling.md) files in memory
and polling,
[0124](../../docs/decisions/0124-adaptive-interrupt-coalescing-for-disks.md) interrupt coalescing,
[0125](../../docs/decisions/0125-large-disk-reads-shared-with-the-kernel.md) shared large reads,
[0126](../../docs/decisions/0126-discard-and-write-zeroes.md) discard and write-zeroes,
[0127](../../docs/decisions/0127-several-queues-for-disks.md) several queues,
[0301](../../docs/decisions/0301-joint-flushes-of-raw-disks.md) joint flushes,
[0128](../../docs/decisions/0128-disk-io-without-io_uring.md) hosts without io_uring,
[0214](../../docs/decisions/0214-rings-from-another-process.md) rings from another process,
[0273](../../docs/decisions/0273-file-ends-in-the-ring-server.md) the end of their files,
[0232](../../docs/decisions/0232-forks-of-a-program-with-threads.md) its start in a program with
several threads,
[0129](../../docs/decisions/0129-default-io_uring-setup-and-page-cache-for-disks.md) options of
io_uring, and the page cache,
[0238](../../docs/decisions/0238-direct-io-for-disks.md) direct I/O,
[0130](../../docs/decisions/0130-small-disk-writes-in-a-worker-of-the-disk.md) small writes,
[0146](../../docs/decisions/0146-disk-batches-on-a-shared-cpu.md) batches on a shared CPU,
[0158](../../docs/decisions/0158-disk-server-protocol.md) and
[0236](../../docs/decisions/0236-disk-layers-from-a-disk-server.md) disk servers,
[0196](../../docs/decisions/0196-foreign-image-formats.md) other image formats,
[0231](../../docs/decisions/0231-snapshots-with-disks-as-open-files.md) passed layers.
