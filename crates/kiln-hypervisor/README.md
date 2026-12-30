# kiln-hypervisor

Hypervisor traits for VMs and vCPUs.

**Runs in** the VM process, mainly on the vCPU threads · **Works on** Linux and macOS ·
**Uses `unsafe`** only to read the counter of an aarch64 processor

## The problem

A VMM needs only a few operations of a hypervisor: create a VM, add memory, run a vCPU, raise an
interrupt. The interfaces of the hypervisors are much larger, and differ from each other. If a VMM
uses one of them directly in many places, it is bound to this hypervisor, and its devices cannot be
tested without it.

This crate defines the operations as Rust traits, with types that belong to no hypervisor. A
separate crate implements them for each hypervisor:

| Crate | Hypervisor | Host |
|---|---|---|
| [`kiln-kvm`](../kiln-kvm/README.md) | KVM | Linux, x86-64 and aarch64 |
| [`kiln-hypervisor-framework`](../kiln-hypervisor-framework/README.md) | Hypervisor.framework | macOS 26, Apple silicon |

One function of [`kiln-vmm`](../kiln-vmm/README.md) opens the hypervisor of the host. All other code
has only the traits.

## How it works

```mermaid
flowchart TB
    subgraph traits["traits"]
        hypervisor["Hypervisor"] -->|creates| vm["Vm"]
        vm -->|creates| vcpu["Vcpu"]
        vm --- interrupt["InterruptController"]
        vm --- pluggable["PluggableMemoryController"]
        vm --- readonly["ReadOnlyMemoryController"]
        vm --- registers["DeviceMemoryController"]
        vm -.-|optional| doorbell["DoorbellController"]
        vm -.-|optional| pages["WrittenPageRecorder"]
        vm -.-|optional| host["HostDeviceController"]
        interrupt -.-|optional| lines["InterruptLineController"]
        vm -.-|optional| saved["SavableInterruptController<br>(aarch64)"]
    end
    vcpu -->|"device accesses"| access["DeviceAccess<br>(implemented by the bus)"]
    traits -.->|implemented by| kvm["kiln-kvm"]
    traits -.->|implemented by| framework["kiln-hypervisor-framework"]
```

**Small traits for devices.** A network device needs only doorbells and interrupts, but no complete
VM. `Vm` therefore consists of several traits. Device tests implement only the required trait, and
run without KVM.

**Optional parts.** Some hypervisors have no doorbells, no `irqfd`, or no record of written pages.
A method of `Vm` returns each of these parts as an `Option`. If the part is missing, the VMM uses a
slower path, as for doorbells, or reports an error that names the missing feature. No backend
implements a method that only fails.

**The run loop.** `Vcpu::run` enters the guest, and returns only if the vCPU is interrupted, if it
reaches a trap of the debugger, or if the guest crashes with a triple fault or uses PSCI to reset or
power off. All device accesses are passed to `DeviceAccess`. A read from an address without a device
returns all ones, as on a PC.

**Dynamic calls.** The traits are used as trait objects. Each backend has its own run loop, so a
dynamic call occurs only for an exit that reaches a device. Such an exit costs about 1 to 3 µs, and
the call a few nanoseconds.

**Registers and states.** The registers of aarch64 have the IDs of KVM, which encode the names of the
architecture. The state of a vCPU is a value that can be saved. It contains what KVM reports, and is
part of the snapshot format. A backend without support for it returns an error.

## How it fails

`HypervisorError` names the action that failed, and contains the error of the system. A missing
feature of the hypervisor has its own variant, with the name of the feature.

## Compared with Firecracker and Cloud Hypervisor

| | Kiln | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---|---|---|
| Abstraction | traits | none, uses KVM directly | traits |
| Backends | KVM and Hypervisor.framework | KVM | KVM and Microsoft Hypervisor |
| Missing parts of a hypervisor | an `Option` for each part | not applicable | default methods and compile features |

The traits of Cloud Hypervisor cover more: three processor architectures, and confidential VMs.

## Code map

| File | Contents |
|---|---|
| `hypervisor.rs`, `vm.rs`, `vcpu.rs` | the main traits |
| `doorbell_controller.rs`, `interrupt_controller.rs`, `signals.rs` | doorbells and interrupts |
| `pluggable_memory_controller.rs`, `read_only_memory_controller.rs` | memory hotplug and read-only memory |
| `device_memory_controller.rs` | the registers of PCI devices of the host in the guest |
| `written_page_recorder.rs`, `host_device_controller.rs` | optional parts: the record of written pages, and devices of the host |
| `debugging.rs` | breakpoints, watchpoints and steps for a debugger |
| `statistics.rs` | the statistics that a hypervisor collects for a vCPU |
| `error.rs` | the errors |
| `x86_64.rs`, `x86_64/` | the traits and types for x86-64: `cpuid`, registers, clocks and the state of a vCPU |
| `aarch64.rs`, `aarch64/` | the traits and types for aarch64: registers, counters, and the states of a vCPU and of the GIC |

[`kiln-vmm`](../kiln-vmm) contains the vCPU threads, and [`kiln-cpu`](../kiln-cpu) determines the
`cpuid` leaves.

## Tests

`cargo test -p kiln-hypervisor` runs the unit tests, on Linux and macOS. The traits are tested with
each backend, in its own crate.

## Decisions

- [0112](../../docs/decisions/0112-architecture-specific-modules.md): architecture-specific modules
- [0261](../../docs/decisions/0261-hypervisor-independent-core.md): hypervisor-independent core
