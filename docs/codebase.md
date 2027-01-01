# Codebase guide

Kiln is a Cargo workspace of about 90 crates, each for one concern. This guide shows how the crates
depend on each other, follows three operations through the code, and lists every crate. It is for
readers who want to understand or change the code. [Architecture](ARCHITECTURE.md) explains the
design: processes, threads, queues, state and forks.

## Crate map

An arrow means "depends on". A crate may use the crates of its own layer, and those of all layers
that its arrows reach, also through other layers.

```mermaid
flowchart TD
    Program["Program<br/>kiln, kiln-command-line, kiln-jailer"]
    Client["Client<br/>kiln-sdk, kiln-api"]
    Images["Container images<br/>kiln-image-store, kiln-registry"]
    Agent["Guest agent<br/>kiln-agent, kiln-agent-protocol"]
    Machine["Machine<br/>kiln-vmm"]
    Devices["Devices<br/>kiln-block, kiln-net, kiln-vsock"]
    Platform["Platform<br/>kiln-virtio, kiln-pci, kiln-boot"]
    Hypervisor["Hypervisor<br/>kiln-hypervisor, kiln-kvm"]
    Memory["Guest memory<br/>kiln-memory, kiln-paging"]
    Formats["Formats and protocols<br/>kiln-spec, kiln-snapshot"]
    Foundation["Foundation<br/>kiln-units, kiln-confinement, kiln-event-loop"]
    Program --> Client
    Program --> Machine
    Program --> Images
    Client --> Agent
    Client --> Formats
    Machine --> Devices
    Devices --> Platform
    Platform --> Hypervisor
    Hypervisor --> Memory
    Memory --> Formats
    Formats --> Foundation
    Agent --> Foundation
    Images --> Foundation
```

Three properties of this map are deliberate:

- **The machine does not know its clients.** No crate from `kiln-vmm` down depends on the API or on
  the command line, which calls the methods of `kiln_vmm::Vm`.
- **A client does not contain a VMM.** No arrow leads from the client to the machine, so a program
  with `kiln-sdk` does not link the code that runs VMs.
- **Devices do not know the hypervisor.** They use the traits of `kiln-hypervisor`. Only `kiln-vmm`
  selects `kiln-kvm` or `kiln-hypervisor-framework`.

A test compares the map and the [tables](#crates) with the `Cargo.toml` files. A dependency against
the direction of the arrows therefore fails `cargo xtask check`.

## Three operations in the code

The paths are relative to `crates`.

### Start of a VM: `kiln run --detach`

```mermaid
sequenceDiagram
    participant C as kiln run
    participant P as VM process
    participant L as Loader thread
    participant V as vCPU threads
    C->>P: start the process, connect to its API socket
    C->>P: POST /v1/vms with the spec
    Note over P: check the spec and open its files
    P->>L: load the kernel
    P-->>C: created
    Note over P: create devices and vCPUs, confine the threads
    C->>P: POST /v1/vms/NAME/start
    P->>V: resume
    Note over V: KVM_RUN
```

| Step | Code |
|---|---|
| Flags and the file become a spec | `kiln-command-line/src/run.rs`, `kiln-spec` |
| The name is reserved, and a process started for the VM | `kiln-command-line/src/background/launching.rs` |
| The process receives the request | `kiln-api/src/routes`, then `kiln-command-line/src/one_vm/service.rs` |
| The spec is checked, and its files are opened | `kiln-vmm/src/machine/planned.rs`, method `new` |
| A thread loads the kernel, while the rest continues | `kiln-vmm/src/machine/loader.rs`, `kiln-boot` |
| The devices and vCPUs are created | `kiln-vmm/src/machine/planned.rs`, method `assemble`, and `virtio_devices.rs` |
| Each thread gives up its permissions | `kiln-confinement` |
| The vCPUs run | `kiln-vmm/src/vcpus/thread/vcpu_loop.rs`, `kiln-kvm/src/vcpu.rs` |

### A disk read of the guest

```mermaid
sequenceDiagram
    participant G as Guest driver
    participant K as KVM
    participant W as I/O worker
    participant H as Host kernel
    G->>K: write to the doorbell of the queue
    K->>W: event
    Note over W: read and check the descriptor chain
    W->>H: io_uring request into guest memory
    H-->>W: completion
    Note over W: fill the used ring
    W->>K: interrupt message
    K->>G: interrupt
```

| Step | Code |
|---|---|
| KVM turns the write into an event, without an exit to Kiln | `kiln-virtio/src/pci_transport/doorbells.rs` |
| The worker wakes up, and runs the task of the queue | `kiln-event-loop/src/worker` |
| The chain is copied from guest memory and checked | `kiln-virtio/src/queue.rs` and `chain.rs`, `kiln-memory` |
| The request is parsed, and its range compared with the disk | `kiln-block/src/request/demand.rs` |
| The overlay and its layers determine the file for each sector | `kiln-block/src/request/location.rs`, `kiln-overlay` |
| The kernel reads directly into guest memory | `kiln-block/src/linux/rings` |
| The driver is notified | `kiln-virtio/src/active_queue.rs`, `kiln-interrupts` |

### A snapshot: `kiln snapshot create`

| Step | Code |
|---|---|
| The client creates the files, because the VM process cannot open any | `kiln-command-line/src/snapshot/create.rs`, `kiln-sdk` |
| The request and the open files reach the control thread | `kiln-api/src/passed_files.rs`, `kiln-command-line/src/one_vm/snapshot_requests.rs` |
| The memory is copied while the guest runs | `kiln-vmm/src/machine/live_copy.rs` |
| The vCPUs stop, and the devices return their queues | `kiln-vmm/src/vcpus.rs`, `kiln-vmm/src/machine/resting.rs`, `kiln-virtio/src/session_runner.rs` |
| Each part returns its state | `kiln-vmm/src/machine/state.rs` |
| The loader thread writes the remaining memory and the state | `kiln-vmm/src/snapshot/job`, `kiln-snapshot` |
| The guest continues, while the disks are copied | `kiln-vmm/src/machine/saving.rs`, `kiln-block/src/disk_writer.rs` |

A restore creates the machine from this state in `kiln-vmm/src/machine/resting/restoring.rs`. A fork
does the same in a child process, in `kiln-vmm/src/machine/forking.rs`, without a file in between.

## First reading

1. [Concepts](concepts.md), for the terms and for the files of a VM.
2. [Architecture](ARCHITECTURE.md), up to "Queue ownership".
3. `kiln-entropy`, the smallest device, with [Writing a device](writing-a-device.md).
4. `kiln-vmm/src/machine.rs`, whose types are the phases of a machine: paused, running and at rest.
5. `kiln-vmm/src/lifecycle.rs`, for the operations on a VM that the API offers.

The [decision records](decisions) explain why the code has its form. Comments refer to them by
number.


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

## Crates

The layers of the [map](#crate-map), from the top to the bottom. Each README
explains the problem that its crate solves, how the crate works, and how it fails.

### Program

The executable, and the parts of it that only run beside a VM: the jail before the start, the
gateway for remote clients and the exporter of traces.

| Crate | Contents |
|---|---|
| [`kiln`](../crates/kiln/README.md) | The program: an allocator and a call into the command line |
| [`kiln-command-line`](../crates/kiln-command-line/README.md) | The program's commands, and the thread that controls a VM |
| [`kiln-jailer`](../crates/kiln-jailer/README.md) | Confines the process: namespaces, root directory, cgroup, privileges |
| [`kiln-tls-gateway`](../crates/kiln-tls-gateway/README.md) | Gives clients with a certificate access to the API of a VM over TCP, from a separate process |
| [`kiln-trace-exporter`](../crates/kiln-trace-exporter/README.md) | OTLP exporter for trace spans, in a confined process |

### Client

The API and its Rust client. The command line uses the same client as other programs.

| Crate | Contents |
|---|---|
| [`kiln-sdk`](../crates/kiln-sdk/README.md) | The Rust client, used by the command line |
| [`kiln-api`](../crates/kiln-api/README.md) | The native API's server and documents |

### Container images

Downloads a container image, and converts it to a disk. All of this happens before the VM exists.

| Crate | Contents |
|---|---|
| [`kiln-image-store`](../crates/kiln-image-store/README.md) | Store of converted container images, which confined processes download and create |
| [`kiln-registry`](../crates/kiln-registry/README.md) | Client for registries of container images, over HTTPS |
| [`kiln-oci-image`](../crates/kiln-oci-image/README.md) | Conversion of OCI container images to ext4 filesystems |

### Guest agent

The program that runs inside the guest, and what the host needs to talk to it.

| Crate | Contents |
|---|---|
| [`kiln-agent`](../crates/kiln-agent/README.md) | The guest agent, which runs commands, copies files and connects to servers for the host. In guests from container images, it is also the init process |
| [`kiln-agent-protocol`](../crates/kiln-agent-protocol/README.md) | The protocol between the host and the guest agent |
| [`kiln-file-copy`](../crates/kiln-file-copy/README.md) | File copy: reads files on one side and creates them on the other, which trusts no file name |

### Machine

The only crate that knows all parts of a VM. It creates them from a spec, a snapshot or a parent,
connects them, and brings them to rest together.

| Crate | Contents |
|---|---|
| [`kiln-vmm`](../crates/kiln-vmm/README.md) | The machine: assembles the parts below, and manages its lifecycle |

### Devices

One crate for each kind of device, and the host side of disks, networks and shared directories. A
device knows its queues, its files and the guest memory, but not the hypervisor backend.

| Crate | Contents |
|---|---|
| [`kiln-block`](../crates/kiln-block/README.md) | Disks (virtio-blk), with overlays and layers |
| [`kiln-pmem`](../crates/kiln-pmem/README.md) | Images that the guest maps as persistent memory (virtio-pmem) |
| [`kiln-net`](../crates/kiln-net/README.md) | Network cards (virtio-net) |
| [`kiln-vsock`](../crates/kiln-vsock/README.md) | Connections between programs of the guest and sockets of the host (virtio-vsock) |
| [`kiln-entropy`](../crates/kiln-entropy/README.md) | Random numbers for the guest (virtio-rng) |
| [`kiln-balloon`](../crates/kiln-balloon/README.md) | Return of free guest memory to the host (virtio-balloon) |
| [`kiln-memory-hotplug`](../crates/kiln-memory-hotplug/README.md) | The virtio device through which a guest gains memory and returns it |
| [`kiln-shared-directory`](../crates/kiln-shared-directory/README.md) | The virtio device for shared host directories, which passes FUSE requests to a file server and transfers the content of open files |
| [`kiln-vhost-user`](../crates/kiln-vhost-user/README.md) | Connects a virtio device to the process that implements it, and reconnects after a restart |
| [`kiln-vhost`](../crates/kiln-vhost/README.md) | Passes the queues of a network card to the host kernel (vhost-net), and takes them back |
| [`kiln-passthrough`](../crates/kiln-passthrough/README.md) | Gives a guest control of a PCI device of the host, with VFIO and the IOMMU |
| [`kiln-image`](../crates/kiln-image/README.md) | Opening and locking the images of disks and pmem devices |
| [`kiln-image-formats`](../crates/kiln-image-formats/README.md) | Read-only access to qcow2, VHD, VHDX and VMDK disk images |
| [`kiln-served-image`](../crates/kiln-served-image/README.md) | Disk images that a disk server fetches on demand |
| [`kiln-file-server`](../crates/kiln-file-server/README.md) | FUSE server for host directories, in a confined process |
| [`kiln-host-network`](../crates/kiln-host-network/README.md) | A host network that is exclusive to one VM and is removed with it |
| [`kiln-user-network`](../crates/kiln-user-network/README.md) | Starts passt, or gvproxy on macOS, which serves a network without privileges |
| [`kiln-dhcp`](../crates/kiln-dhcp/README.md) | Answers the DHCP requests of a guest on a network that Kiln creates |
| [`kiln-metadata`](../crates/kiln-metadata/README.md) | Serves host-provided metadata to a guest over HTTP, with its own TCP endpoint |
| [`kiln-rate-limit`](../crates/kiln-rate-limit/README.md) | Limits how much a device may do per second |

### Platform

What a guest finds on any machine: buses, interrupts, CPUs, firmware tables and the kernel in
memory. The virtio transport, on which most devices are built, is here too.

| Crate | Contents |
|---|---|
| [`kiln-virtio`](../crates/kiln-virtio/README.md) | Virtqueues, the front end and the PCI transport |
| [`kiln-pci`](../crates/kiln-pci/README.md) | The PCI bus, configuration spaces, BARs and MSI-X |
| [`kiln-interrupts`](../crates/kiln-interrupts/README.md) | Device interrupt delivery: messages, routes and the I/O APIC |
| [`kiln-bus`](../crates/kiln-bus/README.md) | Looks up the device at an address or port |
| [`kiln-devices`](../crates/kiln-devices/README.md) | Platform devices: serial port, real-time clocks, power button, power control, i8042, pvpanic |
| [`kiln-identity`](../crates/kiln-identity/README.md) | Tells a guest that it has resumed as a copy (VMGenID and VMClock) |
| [`kiln-boot`](../crates/kiln-boot/README.md) | Loads kernels and firmware, and the data they expect to find in memory |
| [`kiln-unified-kernel`](../crates/kiln-unified-kernel/README.md) | Parser for unified kernel images, which contain a kernel, an initramfs and a command line |
| [`kiln-compressed-kernel`](../crates/kiln-compressed-kernel/README.md) | Decoder for the compressed aarch64 kernels of Linux distributions |
| [`kiln-acpi`](../crates/kiln-acpi/README.md) | ACPI tables, which describe the hardware to x86-64 guests, and to aarch64 guests with hotplug |
| [`kiln-device-tree`](../crates/kiln-device-tree/README.md) | The device tree, which describes the hardware to aarch64 guests |
| [`kiln-efi`](../crates/kiln-efi/README.md) | The EFI system table, through which aarch64 guests find ACPI tables without firmware |
| [`kiln-cpu`](../crates/kiln-cpu/README.md) | What a vCPU reports about itself (CPUID and MSRs, or the feature registers of aarch64), and whether a host fits a saved guest |
| [`kiln-cpu-caches`](../crates/kiln-cpu-caches/README.md) | The CPU caches of the host, which the device tree and the ACPI tables describe to aarch64 guests |

### Hypervisor

The traits for a VM and its vCPUs, with one backend for each host system.

| Crate | Contents |
|---|---|
| [`kiln-hypervisor`](../crates/kiln-hypervisor/README.md) | The traits for a VM and its vCPUs |
| [`kiln-kvm`](../crates/kiln-kvm/README.md) | The backend for KVM |
| [`kiln-hypervisor-framework`](../crates/kiln-hypervisor-framework/README.md) | The backend for Hypervisor.framework of macOS, for guests on a Mac |
| [`kiln-debugger`](../crates/kiln-debugger/README.md) | The remote protocol of GDB, for debuggers of a guest kernel |

### Guest memory

The only way to access the memory of a guest, and its supply on demand.

| Crate | Contents |
|---|---|
| [`kiln-memory`](../crates/kiln-memory/README.md) | Guest RAM |
| [`kiln-paging`](../crates/kiln-paging/README.md) | Fills guest memory on demand, from a file or a memory server |

### Formats and protocols

Documents, files and messages that other programs, other hosts or later versions of Kiln read.

| Crate | Contents |
|---|---|
| [`kiln-spec`](../crates/kiln-spec/README.md) | The document that describes a VM |
| [`kiln-snapshot`](../crates/kiln-snapshot/README.md) | The snapshot format, reading of older formats, and the location of each page in a snapshot chain |
| [`kiln-migration`](../crates/kiln-migration/README.md) | The protocol between the two hosts of a live migration |
| [`kiln-memory-protocol`](../crates/kiln-memory-protocol/README.md) | The protocol between a VM and a memory server |
| [`kiln-disk-protocol`](../crates/kiln-disk-protocol/README.md) | The protocol between a VM and a disk server |
| [`kiln-overlay`](../crates/kiln-overlay/README.md) | The overlay format: holds a guest's writes to a disk, while the disk itself stays unchanged |
| [`kiln-message-socket`](../crates/kiln-message-socket/README.md) | Connections for JSON messages and open files to programs on the same host, such as a memory server |
| [`kiln-content-server`](../crates/kiln-content-server/README.md) | Library for authors of memory servers and disk servers. Kiln itself does not use it |
| [`kiln-cpu-profile`](../crates/kiln-cpu-profile/README.md) | Names of CPU features, and profiles that limit a guest to some of them |
| [`kiln-core-file`](../crates/kiln-core-file/README.md) | ELF core files of a guest, for debuggers of its kernel |
| [`kiln-packet-filter`](../crates/kiln-packet-filter/README.md) | Decides which guest frames may leave the guest's network |
| [`kiln-packet-headers`](../crates/kiln-packet-headers/README.md) | Ethernet, IPv4 and UDP headers of packets that Kiln sends to a guest |

### Foundation

Single host facilities and basic types. These crates know nothing about VMs.

| Crate | Contents |
|---|---|
| [`kiln-units`](../crates/kiln-units/README.md) | `GuestAddress`, `ByteSize` and other quantities with units |
| [`kiln-error-codes`](../crates/kiln-error-codes/README.md) | Stable error codes and their explanations |
| [`kiln-confinement`](../crates/kiln-confinement/README.md) | What each kind of thread may request from the host: system calls and paths |
| [`kiln-fork`](../crates/kiln-fork/README.md) | Forks a process into a copy that has only what it is given |
| [`kiln-thread`](../crates/kiln-thread/README.md) | Threads with stacks smaller than a huge page, and their CPU time |
| [`kiln-event`](../crates/kiln-event/README.md) | Events between threads, on Linux and macOS |
| [`kiln-event-loop`](../crates/kiln-event-loop/README.md) | The event loop of the workers, with epoll or `kqueue` |
| [`kiln-unix-socket`](../crates/kiln-unix-socket/README.md) | Listens at a path, for one user and one process, and passes open files |
| [`kiln-file-sync`](../crates/kiln-file-sync/README.md) | Durable writes to files, also through the volatile cache of a drive |
| [`kiln-direct-io`](../crates/kiln-direct-io/README.md) | Direct I/O to disk images: alignment, transfers through aligned buffers, and the order of writes to a block |
| [`kiln-ioctl`](../crates/kiln-ioctl/README.md) | Requests to the drivers of Linux, which fail on other systems |
| [`kiln-tap`](../crates/kiln-tap/README.md) | Opens and creates tap devices, for the network device and for clients that fork a VM |
| [`kiln-vfio-files`](../crates/kiln-vfio-files/README.md) | Finds and opens the files of a PCI device of the host, for the VM process and for clients |
| [`kiln-tls`](../crates/kiln-tls/README.md) | TLS configuration for the API over TCP and for public servers |
| [`kiln-random`](../crates/kiln-random/README.md) | Random bytes from the kernel |
| [`kiln-crc32c`](../crates/kiln-crc32c/README.md) | CRC-32C, the checksum of ext4 and VHDX metadata |
| [`kiln-program-memory`](../crates/kiln-program-memory/README.md) | Unmaps program code that is no longer needed, and maps it before a request |
| [`kiln-crash-report`](../crates/kiln-crash-report/README.md) | Crash reports for panics, fatal signals and failed allocations, without locks |
| [`kiln-metrics`](../crates/kiln-metrics/README.md) | Zero-cost counters, and their Prometheus text format |
| [`kiln-trace`](../crates/kiln-trace/README.md) | Trace spans for the operations of a VM, in the data model of OpenTelemetry |

### Tools and tests

`kiln-bench`, `kiln-lab-files`, `kiln-model-checking`, `kiln-test-files`, `kiln-test-guest`,
`kiln-test-process`, `kiln-fuzz` and `xtask` are not shipped.

- **Unit tests** are next to the code. The tests that boot guests are in
  `kiln-vmm/tests/linux_guests` for the machine, and in `kiln/tests` for the program. Both have one
  file for each subject.
- **Fuzz targets** exist for everything that a guest or a client can reach, in the directory `fuzz`
  ([decision 0025](decisions/0025-fuzzing.md)).
- **Proofs** with Kani are in the modules `proofs`, which are not compiled otherwise ([decision
  0223](decisions/0223-proofs-with-kani.md)).
- **Concurrency models** with loom are in `tests/*_model` of the crates whose threads share state.
  They run the production code with the primitives of
  [`kiln-model-checking`](../crates/kiln-model-checking/README.md), and check that they find
  deliberate mistakes.

### Unsafe code

Unsafe code is confined to small modules of `kiln-memory`, `kiln-hypervisor`, `kiln-kvm`,
`kiln-hypervisor-framework`, `kiln-event` (`kqueue`), `kiln-block` (disk I/O), `kiln-file-sync`
(`sync_file_range`), `kiln-ioctl`, `kiln-tap` and `kiln-vhost` (ioctls), `kiln-vhost-user` (event
descriptors), `kiln-passthrough` (VFIO), `kiln-event-loop` (`epoll_wait`), `kiln-host-network` (a
thread enters a new network), `kiln-fork`, `kiln-vmm`, `kiln-file-server`, `kiln-trace-exporter`,
`kiln-image-store` and `kiln-command-line` (forks), `kiln-confinement` (system calls of another
process), `kiln-crash-report` (signal handlers), `kiln-jailer`, `kiln-program-memory`, `kiln-thread`
and `kiln` (the allocator). Every other crate of the program forbids it.
