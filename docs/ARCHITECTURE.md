# Architecture

This document describes how Kiln is structured, and why. It describes the design that the code is
written to. The [feature comparison](FEATURES.md) states which parts are not yet implemented. The
underlying decisions are [0007](decisions/0007-crates-and-dependencies.md),
[0008](decisions/0008-threads-and-io.md) and [0009](decisions/0009-state-and-queue-ownership.md).

## Process model

One process runs one VM. Everything a guest can reach is in that process, which holds nothing
belonging to any other guest. To list VMs, the command line reads the runtime directory; there is no
daemon to query. For network clients, `kiln expose` runs alongside as a separate process, so that
its key is never near a guest ([decision 0046](decisions/0046-the-api-over-a-network.md)). Each
shared host directory also has a process of its own, a confined fork of the VM process that opens
the files for the guest ([decision 0099](decisions/0099-shared-host-directories.md)). A forkable VM
and a VM with hotplug have one that creates the `io_uring` instances of new disks ([decision
0214](decisions/0214-rings-from-another-process.md)), and connects to their [disk
servers](decisions/0228-hotplug-of-served-disks.md) and to the back ends of new [vhost-user
devices](decisions/0249-hotplug-of-vhost-user-devices.md). A VM with hotplug has another one that
starts the file servers of new shared directories ([decision
0237](decisions/0237-hotplug-of-shared-directories.md)). If
[tracing](tracing.md) is on, another confined fork sends the spans to a collector, so that no thread
of the VM process needs the network ([decision 0189](decisions/0189-opentelemetry-tracing.md)).
Before a VM from a container image starts, one confined process downloads the image, and another one
converts it ([decision 0200](decisions/0200-oci-images.md)).

```text
                 ┌──────────────── kiln (one VM) ────────────────┐
  API socket ───▶│ control thread: API, lifecycle, hotplug       │
                 │     │ owns the Machine                        │
                 │     ├─▶ vCPU threads: KVM_RUN, register exits │
                 │     └─▶ I/O workers: queues of every device   │
                 └───────────────────────────────────────────────┘
```

| Thread | Count | Role | May block on |
|---|---|---|---|
| Control | 1 | Serves the API, owns the machine, starts and stops the other threads | Requests to other threads, with a deadline |
| vCPU | 1 per vCPU | Runs the guest; handles device register accesses | Only the guest |
| I/O worker | 1, or as many as the spec requests | Moves data between virtqueues and the host | Only its event loop |
| Disk worker | 1 for each writable disk that is not on a tmpfs, up to `io.workers` for several queues | Serves one disk, and copies small writes to the page cache of the host | The storage, during a write |
| pmem worker | 1 for each writable pmem device | Syncs the image for the flushes of the guest | The storage, during a sync |
| vsock worker | 1 if `vsock.host_ports` is set | Serves the vsock device, and connects to sockets of the host | Only its event loop |
| Share worker | 1 for each shared directory | Copies requests to the file server, and transfers the content of open files | The storage, during a transfer |
| Loader | 1 | Loads the guest's boot images, or prefetches the working set of a restored guest, and releases resources needed only during startup | The files it reads |
| Pager | 1, if the VM was restored lazily | Reads each part of guest memory on first access | The snapshot it reads. Any other thread may wait for the pager, so it waits for none of them |
| Device client | 1 per vhost-user device | Passes the queues of the device to its back end, and connects again after a restart of the back end | A message to the back end, for up to 10 s |
| Disk client | 1 per image from a disk server | Requests missing pieces from the server, and connects again after its restart | Only its event loop |
| Console | 1, if there is a console | Moves data between the serial port and a terminal, pipe or file, and any attached clients | That file. The control thread waits for the console at most 1 s |

Other devices do not own threads. A device hands each of its queues to a worker as a task, and the
assignment of queues to workers is configurable. With a single worker, Kiln is as small as
Firecracker. With one worker per queue, it scales out like Cloud Hypervisor. A disk with several
queues has a task for each of them, and a network card has one for each queue pair. These tasks can
share a worker ([0127](decisions/0127-several-queues-for-disks.md),
[0131](decisions/0131-several-queue-pairs-for-networks.md)).

## Request path

1. The guest writes to a queue's notify register. KVM turns the write into an eventfd signal
   (`ioeventfd`), so the vCPU does not exit to userspace.
2. The worker that owns the queue wakes, reads the descriptor chains, validates them and submits
   I/O. Disks use io_uring, except for small requests to images on a tmpfs, and small writes
   ([0130](decisions/0130-small-disk-writes-in-a-worker-of-the-disk.md)). If the host forbids
   io_uring, each disk queue has a worker of its own for synchronous requests
   ([0128](decisions/0128-disk-io-without-io_uring.md)). Taps and sockets are non-blocking.
3. Completions wake the same worker. It fills the used ring, and passes the interrupt message to KVM
   (`KVM_SIGNAL_MSI`).

A task handles a bounded number of requests before it yields to the next one, so a busy queue cannot
starve the others. A task is woken once per notification, whether or not it reads the eventfd, which
saves one system call per notification.

Register accesses take the slow path: the vCPU exits the kernel, looks up the device on the bus and
calls it. These accesses happen during driver initialisation and rarely afterwards.

## Queue ownership

A virtio device has two halves, and exactly one of them holds the queues at any time.

- The **front end** holds the registers and features, and lives on the bus.
- The **back end** holds the queues and the host files, and lives in a worker.

When the driver is ready, the front end moves the queues into the back end and sends the back end to
a worker. On device reset or VM pause, the worker completes the in-flight requests and sends the
back end back. Cloud Hypervisor moves queues into threads in the same way. Firecracker shares each
device between its threads behind a lock. Kiln also moves the queues back, so a queue in use cannot
be reconfigured or saved: no other thread has access to it.

Reclaiming the queues takes as long as the slowest in-flight request, and no vCPU blocks on it.
After a reset, the status register keeps its old value until the worker has returned the queues,
which is what the specification requires drivers to wait for. To pause a VM, Kiln first signals all
devices and then waits for them. A pause therefore takes as long as the slowest device, not the sum
of all devices.

A device is always created paused, from a state, and then resumed. A new VM and a restored VM differ
only in the source of that state.

[Writing a device](writing-a-device.md) describes the parts of a new device.

## Guest memory

The guest can modify its memory at any time, including between a check and a use. No Rust reference
to guest memory therefore exists anywhere:

- values are copied out before they are validated, and only the copy is used;
- bulk data moves directly between guest memory and the kernel, by address, after a range check;
- every access goes through `kiln-memory`, the only crate allowed to touch guest memory, which
  marks written pages for incremental snapshots.

Guest RAM is private to the process and backed by huge pages, which halves guest boot time. It is a
memfd or a file only where another party must also map it. The mapping method and page size
determine both boot time and density, and are measured rather than assumed ([decision
0028](decisions/0028-private-guest-memory.md)). The spec can also select small or reserved huge
pages ([decision 0138](decisions/0138-huge-pages-and-prefaulting.md)).

A second kind of memory is read-only to the guest. PCI configuration spaces are exposed this way:
reads cause no VM exit, and writes reach the device
([decision 0029](decisions/0029-configuration-spaces-as-memory.md)). A restored or forked VM maps
such a space on the first read ([decision 0108](decisions/0108-fork-latency.md)).

## Startup

Most of the time before a guest runs is spent copying its kernel, which is limited by host memory
bandwidth. One thread therefore starts that copy immediately, while the main thread creates the VM,
the devices and the vCPUs.

The guest does not wait for the copy to finish. The image memory is withheld: a vCPU, worker or
system call that touches a missing piece blocks until it arrives, and the loader thread loads that
piece next ([decision 0031](decisions/0031-start-before-all-is-loaded.md)). Where the host does not
allow this, the guest starts once everything is loaded. The same applies to a compressed kernel on
aarch64, which the loader thread decompresses into guest memory
([decision 0191](decisions/0191-compressed-aarch64-kernels.md)).

The same thread then touches the memory that Linux is about to use, so that the host zeroes it
before the vCPU gets there. Two seconds after startup, it releases the memory of the program's own
code, most of which was needed only for startup
([decision 0047](decisions/0047-code-that-has-done-its-work.md)).

A process that is waiting for a request has already done part of this work. No spec affects the
empty VM, its first vCPU, its PCI bus or the first threads, so `kiln serve` creates them in advance
([decision 0071](decisions/0071-a-server-makes-ready-what-every-vm-needs.md)). It opens the API
socket first, so that a client that has just started the process does not wait for this work
([decision 0217](decisions/0217-api-socket-before-the-preparation.md)). It answers a request
to create a VM as soon as the spec and its files are known to be valid. After that response, it
creates the devices and vCPUs ([decision
0168](decisions/0168-assembly-after-the-create-response.md)), the loader writes to guest memory, and
the threads are confined ([decision
0095](decisions/0095-work-deferred-until-after-the-create-response.md)).

## State

Every part of the machine can save its state and be constructed from it, from the part's first
version on. Each device has its own plain, serialisable state type. Construction from a spec and
construction from a saved state share all code after the first step. Snapshots, forks and migrations
are therefore three ways to transport the same state.

To save, the vCPUs stop, the workers complete in-flight requests and return the queues, every part
returns its state, and memory is written or shared. Only a `RestingMachine`, in which all vCPUs and
devices are stopped, has a state, so nothing can be saved too early. A restore creates such a
machine, which is then resumed in the same way as one that was only saved
([decision 0049](decisions/0049-what-a-restored-guest-finds.md)).

Snapshots and restores work as follows:

- The loader thread writes a snapshot to files that the client has opened, because no thread of a
  VM process can open files
  ([decision 0050](decisions/0050-who-opens-the-files-of-a-snapshot.md)). Alternatively, it writes
  everything to one pipe or socket, and a restore reads the memory from there
  ([decision 0097](decisions/0097-snapshot-streams.md)).
- A VM restored from a snapshot is created like any other, by the process that will run it, before
  that process is confined.
- The snapshot files are mapped as guest memory, so all VMs from one snapshot share the pages that
  they only read ([decision 0069](decisions/0069-a-snapshot-is-mapped-as-memory.md)).
- If the snapshot records the guest's working set, the loader reads it ahead while the guest is
  already running ([decision 0070](decisions/0070-a-restore-reads-the-working-set-ahead.md)).
- Memory from a memory server is withheld, and a dedicated thread fetches it on demand
  ([decision 0052](decisions/0052-restored-memory-comes-when-it-is-wanted.md)).
- A live migration sends the memory in passes while the guest runs, then the state, and creates the
  machine from it on the other host ([decision 0175](decisions/0175-live-migration-by-precopy.md)).
  The passes can include the overlays of disks ([decision
  0254](decisions/0254-migration-of-persistent-overlays.md)).
- The restored guest's clocks are stopped until it first runs, and are then all set at once
  ([decision 0055](decisions/0055-what-time-it-is-after-a-restore.md)).

Each machine has an identity: random numbers that are not stored in any snapshot. The guest reads
them from two pages outside its RAM, and receives an interrupt just before it first runs on a
machine other than the previous one
([decision 0056](decisions/0056-how-a-guest-learns-that-it-is-a-copy.md)).

A machine can track the changes to its memory since its last snapshot, or since the snapshot that it
was restored from. KVM reports the guest's writes, and `kiln-memory` reports Kiln's. The next
snapshot then contains only those changes, and a restore reads each page from the newest snapshot
that has it ([decision 0054](decisions/0054-incremental-snapshots.md)). Overlays do the same for
disk sectors. The guest's disk writes form a layer in the snapshot, which any number of restored VMs
can read ([decision 0066](decisions/0066-disks-in-snapshots.md)). The guest runs while its disks
are copied ([decision 0106](decisions/0106-disk-copy-during-guest-execution.md)).

## Forks

A VM created as forkable can be forked while it runs, together with its process. `Vm::fork` brings
the machine to rest, takes its state, and calls `fork(2)` once for each child
([decision 0058](decisions/0058-a-forked-vm-is-a-forked-process.md)). The parent then resumes. On
macOS, a separate process creates the children ([decision
0267](decisions/0267-snapshots-on-macos.md#forks)).

- Guest memory is private to its process, so Linux shares it between the parent and the children
  until one of them writes to it.
- Everything else is recreated in the child, by the same code that restores a snapshot. A machine is
  constructed from open files, so it does not matter that the child cannot open any.
- The child runs one function and exits. It never returns to the parent's call site, because the
  values there belong to threads and files that the child does not have.
- The guest's disk writes so far are frozen and shared by all of them. The parent and each child
  write to a new overlay on top
  ([decision 0063](decisions/0063-disks-that-fork-with-their-vm.md)). An additional process makes
  the frozen writes durable in the background, and only flushes wait for it
  ([decision 0064](decisions/0064-a-fork-does-not-wait-for-the-storage.md)). A temporary overlay
  needs neither ([decision 0065](decisions/0065-overlays-that-go-away-with-their-vm.md)). A
  client can merge the layers of a running VM into one
  ([decision 0166](decisions/0166-merged-layers-for-a-running-vm.md)). The VM process first merges
  former temporary overlays into a file of the client, because no other process can read them
  ([decision 0230](decisions/0230-merge-of-layers-without-a-path.md)).

The API client creates all of a child's resources and sends the open files, because neither process
can open any ([decision 0067](decisions/0067-who-makes-what-a-child-has.md)). `kiln fork` does this
in `background/forking.rs`, and `one_vm/forking.rs` implements what the processes do with the
result.

Only a VM with `lifecycle.forkable` may fork, because its control thread has more permissions
([decision 0059](decisions/0059-only-forkable-vms-may-fork.md)).

## Hotplug

The devices of a VM with `lifecycle.hotplug` can change while it runs ([decision
0135](decisions/0135-pci-hotplug.md)). `Vm::add_disk` creates the device from open files, pauses the
vCPUs, connects the device to a free PCI slot, and resumes them. An interrupt then makes the ACPI
code of the guest notify its PCI driver. A removal takes the opposite path: the driver releases the
device, the ACPI code writes the slot to a register, and the control thread removes the device while
the vCPUs are paused.

`Vm::add_host_device` does the same with a PCI device of the host. Before the pause, it allocates
the guest memory and maps it in the IOMMU, which can take seconds for a large guest. The guest runs
in the meantime. `Vm::add_vhost_user` performs the handshake with the back end before the pause, over
a connection of the client ([decision 0249](decisions/0249-hotplug-of-vhost-user-devices.md)).
`Vm::add_share` first obtains a file server from the process that starts them.
`Vm::add_pmem` maps the image into the guest memory before the pause. After a removal, the last user
of the mapping unmaps the image ([decision 0246](decisions/0246-hotplug-of-pmem-devices.md)).

The number of vCPUs changes between 1 and `cpu.max`
([decision 0137](decisions/0137-vcpu-hotplug.md)). All possible vCPUs exist from the start. The
threads of those that the guest may not use never enter KVM. On aarch64, KVM also refuses to start
them ([decision 0197](decisions/0197-withheld-vcpus-on-aarch64.md)).

## Places of common changes

| Change | Code | Also |
|---|---|---|
| Field of the VM spec | `kiln-spec`, and `kiln-vmm/src/machine`, which creates the parts of the machine | `docs/vm.schema.json`, `docs/openapi.json`, [INTERFACE.md](INTERFACE.md), the SDKs |
| Request of the API | `kiln-api/src/routes/table.rs` and `vm_service.rs`; `kiln-command-line/src/one_vm` implements it | `docs/openapi.json`, [api.md](api.md), the SDKs |
| Command or option | `kiln-command-line/src`, with one file for most commands | `cargo xtask generate-command-reference` |
| Error code | `kiln-error-codes` | [errors.md](errors.md), the SDKs |
| Metric | `kiln-command-line/src/one_vm/metrics` | [metrics.md](metrics.md) |
| System call of a thread | the thread, and `kiln-confinement/src/linux/system_calls/allowed.rs` | the reason, in a comment |
| Virtio device | its crate, and `kiln-virtio` for all devices | [writing-a-device.md](writing-a-device.md) |
| State in snapshots | the state type of the part, and `kiln-snapshot` for the format of the files | [snapshot-format.md](snapshot-format.md) |
| CPU features of guests | `kiln-cpu`, and `kiln-cpu-profile` for their names | [cpu-profiles.md](cpu-profiles.md) |

The tests that boot guests are in `kiln-vmm/tests/linux_guests` for the machine, and in `kiln/tests`
for the program. Both have one file for each subject.

## Crates

The table goes from the program down to the basic types, with related crates together. Absent
dependencies are deliberate: no device knows which hypervisor it runs on, and nothing below
`kiln-vmm` knows about the API. The Go, Python and TypeScript SDKs are not crates, and live in `sdk`
([0075](decisions/0075-the-go-sdk.md), [0076](decisions/0076-the-python-sdk.md),
[0101](decisions/0101-the-typescript-sdk.md)).

| Crate | Contents |
|---|---|
| `kiln-command-line` | The program's commands, and the thread that controls a VM |
| `kiln` | The program: an allocator and a call into the command line |
| `kiln-sdk` | The Rust client, used by the command line |
| `kiln-agent` | The guest agent, which runs commands, copies files and connects to servers for the host. In guests from container images, it is also the init process |
| `kiln-agent-protocol` | The protocol between the host and the guest agent |
| `kiln-file-copy` | File copy: reads files on one side and creates them on the other, which trusts no file name |
| `kiln-api` | The native API's server and documents |
| `kiln-tls-gateway` | Gives clients with a certificate access to that API over TCP, from a separate process |
| `kiln-tls` | TLS configuration for the API over TCP and for public servers |
| `kiln-jailer` | Confines the process: namespaces, root directory, cgroup, privileges |
| `kiln-vmm` | The machine: assembles the parts below, and manages its lifecycle |
| `kiln-image-store` | Store of converted container images, which confined processes download and create |
| `kiln-registry` | Client for registries of container images, over HTTPS |
| `kiln-fork` | Forks a process into a copy that has only what it is given |
| `kiln-program-memory` | Unmaps program code that is no longer needed, and maps it before a request |
| `kiln-paging` | Fills guest memory on demand, from a file or a memory server |
| `kiln-memory-protocol` | The protocol between a VM and a memory server |
| `kiln-disk-protocol` | The protocol between a VM and a disk server |
| `kiln-content-server` | Library for authors of memory servers and disk servers. Kiln itself does not use it |
| `kiln-served-image` | Disk images that a disk server fetches on demand |
| `kiln-message-socket` | Connections for JSON messages and open files to programs on the same host, such as a memory server |
| `kiln-snapshot` | The snapshot format, reading of older formats, and the location of each page in a snapshot chain |
| `kiln-migration` | The protocol between the two hosts of a live migration |
| `kiln-block`, `kiln-pmem`, `kiln-net`, `kiln-vsock`, `kiln-entropy`, `kiln-balloon` | One virtio device each |
| `kiln-shared-directory` | The virtio device for shared host directories, which passes FUSE requests to a file server and transfers the content of open files |
| `kiln-file-server` | FUSE server for host directories, in a confined process |
| `kiln-image` | Opening and locking the images of disks and pmem devices |
| `kiln-image-formats` | Read-only access to qcow2, VHD, VHDX and VMDK disk images |
| `kiln-oci-image` | Conversion of OCI container images to ext4 filesystems |
| `kiln-memory-hotplug` | The virtio device through which a guest gains memory and returns it |
| `kiln-rate-limit` | Limits how much a device may do per second |
| `kiln-overlay` | The overlay format: holds a guest's writes to a disk, while the disk itself stays unchanged |
| `kiln-virtio` | Virtqueues, the front end and the PCI transport |
| `kiln-pci` | The PCI bus, configuration spaces, BARs and MSI-X |
| `kiln-devices` | Platform devices: serial port, real-time clocks, power button, power control, i8042, pvpanic |
| `kiln-identity` | Tells a guest that it has resumed as a copy (VMGenID and VMClock) |
| `kiln-interrupts` | Device interrupt delivery: messages, routes and the I/O APIC |
| `kiln-bus` | Looks up the device at an address or port |
| `kiln-boot` | Loads kernels and firmware, and the data they expect to find in memory |
| `kiln-unified-kernel` | Parser for unified kernel images, which contain a kernel, an initramfs and a command line |
| `kiln-compressed-kernel` | Decoder for the compressed aarch64 kernels of Linux distributions |
| `kiln-acpi` | ACPI tables, which describe the hardware to x86-64 guests, and to aarch64 guests with hotplug |
| `kiln-device-tree` | The device tree, which describes the hardware to aarch64 guests |
| `kiln-efi` | The EFI system table, through which aarch64 guests find ACPI tables without firmware |
| `kiln-cpu` | What a vCPU reports about itself (CPUID and MSRs, or the feature registers of aarch64), and whether a host fits a saved guest |
| `kiln-cpu-caches` | The CPU caches of the host, which the device tree and the ACPI tables describe to aarch64 guests |
| `kiln-cpu-profile` | Names of CPU features, and profiles that limit a guest to some of them |
| `kiln-packet-filter` | Decides which guest frames may leave the guest's network |
| `kiln-dhcp` | Answers the DHCP requests of a guest on a network that Kiln creates |
| `kiln-metadata` | Serves host-provided metadata to a guest over HTTP, with its own TCP endpoint |
| `kiln-packet-headers` | Ethernet, IPv4 and UDP headers of packets that Kiln sends to a guest |
| `kiln-metrics` | Zero-cost counters, and their Prometheus text format |
| `kiln-crash-report` | Crash reports for panics, fatal signals and failed allocations, without locks |
| `kiln-core-file` | ELF core files of a guest, for debuggers of its kernel |
| `kiln-debugger` | The remote protocol of GDB, for debuggers of a guest kernel |
| `kiln-confinement` | What each kind of thread may request from the host: system calls and paths |
| `kiln-unix-socket` | Listens at a path, for one user and one process, and passes open files |
| `kiln-host-network` | A host network that is exclusive to one VM and is removed with it |
| `kiln-ioctl` | Requests to the drivers of Linux, which fail on other systems |
| `kiln-tap` | Opens and creates tap devices, for the network device and for clients that fork a VM |
| `kiln-vfio-files` | Finds and opens the files of a PCI device of the host, for the VM process and for clients |
| `kiln-vhost` | Passes the queues of a network card to the host kernel (vhost-net), and takes them back |
| `kiln-vhost-user` | Connects a virtio device to the process that implements it, and reconnects after a restart |
| `kiln-passthrough` | Gives a guest control of a PCI device of the host, with VFIO and the IOMMU |
| `kiln-trace-exporter` | OTLP exporter for trace spans, in a confined process |
| `kiln-user-network` | Starts passt, or gvproxy on macOS, which serves a network without privileges |
| `kiln-random` | Random bytes from the kernel |
| `kiln-event` | Events between threads, on Linux and macOS |
| `kiln-event-loop` | The event loop of the workers, with epoll or `kqueue` |
| `kiln-hypervisor` | The traits for a VM and its vCPUs |
| `kiln-kvm` | The backend for KVM |
| `kiln-hypervisor-framework` | The backend for Hypervisor.framework of macOS, for guests on a Mac |
| `kiln-memory` | Guest RAM |
| `kiln-spec` | The document that describes a VM |
| `kiln-error-codes` | Stable error codes and their explanations |
| `kiln-thread` | Threads with stacks smaller than a huge page, and their CPU time |
| `kiln-trace` | Trace spans for the operations of a VM, in the data model of OpenTelemetry |
| `kiln-direct-io` | Direct I/O to disk images: alignment, transfers through aligned buffers, and the order of writes to a block |
| `kiln-file-sync` | Durable writes to files, also through the volatile cache of a drive |
| `kiln-crc32c` | CRC-32C, the checksum of ext4 and VHDX metadata |
| `kiln-units` | `GuestAddress`, `ByteSize` and other quantities with units |

`kiln-bench`, `kiln-lab-files`, `kiln-test-files`, `kiln-test-guest` and `xtask` are tools and are
not shipped. Neither is `fuzz/`, which has a target for everything that a guest or a client can
reach (decision 0025).
The modules `proofs` contain proofs with Kani (decision 0223), and are not compiled otherwise.

Unsafe code is confined to small modules of `kiln-memory`, `kiln-hypervisor`, `kiln-kvm`,
`kiln-hypervisor-framework`, `kiln-event` (`kqueue`), `kiln-block` (disk I/O), `kiln-ioctl`,
`kiln-tap` and `kiln-vhost` (ioctls), `kiln-vhost-user` (event descriptors), `kiln-passthrough` (VFIO),
`kiln-event-loop` (`epoll_wait`), `kiln-host-network` (a thread enters a new network), `kiln-fork`,
`kiln-vmm`, `kiln-file-server`, `kiln-trace-exporter`, `kiln-image-store` and `kiln-command-line`
(forks), `kiln-confinement` (system calls of another process), `kiln-crash-report` (signal
handlers), `kiln-jailer`, `kiln-program-memory`, `kiln-thread` and `kiln` (the allocator). Every
other crate of the program forbids it.
