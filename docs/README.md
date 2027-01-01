# Documentation

New to Kiln? Start with the [quick start](../README.md#quick-start), which takes a minute or two.
[Concepts](concepts.md) defines the terms. The commands on the other pages use the kernel and the
root file system of the quick start.

## Getting started

| Page | Content |
|---|---|
| [Quick start](../README.md#quick-start) | Download, first VM, fork, snapshot and restore |
| [Installation](../README.md#install) | Packages for Linux, Homebrew, and the program for macOS |
| [VMs on a Mac](macos.md) | Requirements, first VM and missing features on macOS |
| [Concepts](concepts.md) | Processes, specs, states, names, images, and the ways to copy a VM |
| [Cookbook](cookbook.md) | Tested recipes for networks, warm snapshots, sandboxes and CI runners |
| [Transition from other VMMs](firecracker-and-cloud-hypervisor.md) | Equivalents of the requests and options of Firecracker and Cloud Hypervisor |

## Virtual machines

| Page | Content |
|---|---|
| [Container images](oci-images.md) | VMs from the images of Docker Hub and other registries |
| [Guest distributions](guest-distributions.md) | Kernels of Debian, Ubuntu, Fedora and others, and what each needs |
| [UEFI firmware](firmware.md) | Cloud images with their own boot loader and kernel |
| [Guest agent](guest-agent.md) | `kiln exec`, `kiln cp` and `kiln forward` with your own images, and the protocol |
| [Disks](disks.md) | Images, overlays, disk servers, resizing, queues and rate limits |
| [Networks](networks.md) | Automatic, userspace and tap networks, published ports, egress rules |
| [Shared directories](shared-directories.md) | Host directories in the guest, over virtio-fs |
| [vsock](vsock.md) | Connections between programs in the guest and on the host |
| [Console](console.md) | Destinations of the serial port, and attached clients |
| [Metadata](metadata.md) | A document that the guest reads over HTTP at 169.254.169.254 |
| [pmem devices](pmem.md) | Images that the guest accesses as memory, with DAX |
| [vhost-user devices](vhost-user.md) | Devices of SPDK, Open vSwitch, `virtiofsd` and others |
| [PCI passthrough](pci-passthrough.md) | NVMe disks, network cards and other devices of the host |
| [Memory](memory.md) | Balloon, virtio-mem, huge pages and prefaulting |
| [Hotplug](hotplug.md) | vCPUs, disks, network cards, shared directories, vhost-user devices, pmem devices and PCI devices of a running VM |
| [CPU profiles](cpu-profiles.md) | The CPU features of guests that move between processors |
| [Nested virtualization](nested-virtualization.md) | Guests that run VMs themselves |
| [Snapshots](snapshots.md) | Restore, incremental snapshots, working sets and streams |
| [Forks](forks.md) | Copy-on-write clones of a running VM |
| [Live migration](migration.md) | Moving a running VM to another host |

## Operation

| Page | Content |
|---|---|
| [Host operation](operations.md) | Requirements, systemd, capacity, diagnosis, upgrades and backups |
| [Deadlines](deadlines.md) | Maximum lifetime of a VM, and fencing of a host without a control plane |
| [Remote access](remote-access.md) | The API over TCP, with mutual TLS or with access tokens through a gateway |
| [Versions and support](versions-and-support.md) | Supported releases, stable interfaces and deprecation |
| [Release notes](releases) | The changes of each release |
| [Roadmap](roadmap.md) | The planned features, and features on request |
| [Threat model](threat-model.md) | Actors, defences, residual risks, and the duties of the operator |
| [Jail](jail.md) | A VM process without privileges, in its own root directory and control group |
| [Verifying a release](verifying-releases.md) | Signatures and build provenance |
| [Metrics](metrics.md) | Every metric, and the integration with Prometheus |
| [Monitoring](monitoring.md) | A Grafana dashboard and Prometheus alert rules |
| [Traces and logs](tracing.md) | OpenTelemetry spans of all operations, and logs in JSON |
| [Crash dumps](crash-dumps.md) | Dumps of the guest memory, for `crash` and `drgn` |
| [Kernel debugging](debugging.md) | GDB attached to a running VM |

## Reference

| Page | Content |
|---|---|
| [VM spec](INTERFACE.md#the-spec) | A complete example, the rules, and the kernel arguments |
| [Spec fields](vm.schema.json) | The type, default and range of every field, as JSON Schema |
| [Command line](INTERFACE.md#the-command-line) | The rules for flags and names, signals and exit codes |
| [Commands](commands.md) | The help of every command, with all flags and examples |
| [Error codes](errors.md) | The cause and the fix of every `KILN-E` code |
| [Runtime directory](INTERFACE.md#files) | Sockets, logs and state of each VM |
| [Snapshot format](snapshot-format.md) | The files of a snapshot, and their versions |
| [Overlay format](overlay-format.md) | The file that stores the writes to a disk |

## API and SDKs

| Page | Content |
|---|---|
| [API guide](api.md) | The first VM with `curl`, all requests, changes and events |
| [API requests](openapi.json) | Parameters, bodies and types of every request, as OpenAPI 3.1 |
| [API semantics](INTERFACE.md#the-api) | States, file descriptors, features and error documents |
| [SDK guide](sdk/README.md) | The main tasks in Python, Go and TypeScript, and the Rust SDK |
| [Go](sdk/go.md) | All types and functions of the package `kiln` |
| [Python](sdk/python.md) | All types and functions of the module `kiln` |
| [TypeScript](sdk/typescript.md) | All types and functions of the package `kiln-vmm` |
| [Memory server](memory-server-protocol.md) | Guest memory on demand from your own program |
| [Disk server](disk-server-protocol.md) | Disk images on demand from your own program |

## Internals

| Page | Content |
|---|---|
| [Codebase guide](codebase.md) | The crates and how they depend on each other, and three operations in the code |
| [Architecture](ARCHITECTURE.md) | Processes, threads, queues, guest memory, state and forks |
| [Writing a device](writing-a-device.md) | The device framework, with the entropy device as the example |
| [Decision records](decisions) | The context, the measurements and the alternatives of each choice |
| [Benchmarks](BENCHMARKS.md) | The method, the hosts and the analysis |
| [Results on Intel](benchmarks/aws-intel.md) | AWS m7i.metal-24xl |
| [Results on AMD](benchmarks/aws-amd.md) | AWS c8a.metal-24xl |
| [Results on Graviton3](benchmarks/aws-arm.md) | AWS c7g.metal |
| [Feature comparison](FEATURES.md) | Kiln, Firecracker and Cloud Hypervisor, with the tests of each feature |
| [Command comparison](DX-COMPARISON.md) | The same tasks with the three VMMs |
| [Test coverage](test-coverage.md) | The share of the lines of each crate that the tests execute |

## Contributing

| Page | Content |
|---|---|
| [Contributing](../CONTRIBUTING.md) | The development tools, and the commands to check a change |
| [Code standard](code-standard.md) | The rules for code, documentation and commits |
