# kiln-device-tree

Flattened device tree that describes the virtual hardware to an aarch64 guest.

**Used by** `kiln-boot`, `kiln-vmm` · **Linux only** · **No `unsafe`**

## The problem

A guest kernel has to know its hardware: how many processors exist, how interrupts are delivered,
where the PCI bus is, how to power off. On x86-64, Kiln provides this information in ACPI tables
([`kiln-acpi`](../kiln-acpi/README.md)). On aarch64, Linux finds ACPI tables only through the
tables of UEFI firmware, and Kiln boots a kernel without firmware.

The alternative is a *device tree*. Linux requires one for a direct boot, and receives nothing else:
only the address of the tree is passed in a register. The tree therefore also contains the size of
the RAM, the kernel command line and the address of the initramfs.

A VM with hotplug is the exception: Kiln writes tables of EFI and ACPI itself
([`kiln-efi`](../kiln-efi/README.md)). Its tree contains only the boot parameters and the address of
the EFI tables.

A tree for a VM with three vCPUs has 21 nodes.

## Background: device trees

A device tree consists of **nodes**, which have **properties** and child nodes. This is the node of
the serial port in source form:

```text
serial@9000000 {
    compatible = "ns16550a";
    reg = <0x00 0x9000000 0x00 0x1000>;
    interrupts = <0x00 0x00 0x01>;
};
```

- **`compatible`** selects the driver. The documentation of Linux defines the other properties for
  each value, in a *binding*.
- **`reg`** contains the address and the size of the registers.
- **`interrupts`** contains the type, the number and the trigger of the interrupt.

A node can refer to another node by a number, the *phandle*. For example, the PCI bus refers to the
part of the interrupt controller that receives its interrupts.

The kernel receives the tree in the **flattened** format, a single block of memory:

```text
┌────────┬─────────────────┬──────────────────────────────┬──────────────────────┐
│ header │ reserved memory │ structure                    │ strings              │
│        │ (empty)         │ nodes, properties and values │ names of properties  │
└────────┴─────────────────┴──────────────────────────────┴──────────────────────┘
```

All numbers have big-endian byte order.

## How it works

```mermaid
flowchart LR
    platform["Platform<br>(vCPUs, addresses,<br>interrupts)"] --> nodes["nodes.rs<br>tree of nodes"]
    parameters["BootParameters<br>(RAM, arguments,<br>initramfs)"] --> nodes
    nodes --> blob["blob.rs<br>flattened format"]
```

| Node | Device |
|---|---|
| `chosen` | the command line, the initramfs, the console and random data |
| `memory` | the RAM at boot |
| `cpus`, `psci`, `timer` | the vCPUs with their caches, the interface that starts them, and their timer |
| `hypervisor` | no device: systemd recognises a VM by this node |
| `interrupt-controller` | the GICv3, with its translation service (ITS) or its GICv2m frame |
| `pcie` | the PCI host bridge |
| `serial`, `rtc` | the serial port and the real-time clock |
| `gpio`, `gpio-keys` | the power button, which is a line of a GPIO controller |
| `pvpanic` | the device through which the guest reports a kernel panic |
| `rng`, `ptp` | the VM identity ([`kiln-identity`](../kiln-identity/README.md)) |

- **Virtio devices are not listed.** The guest discovers them on the PCI bus.
- **Linux keeps the addresses of PCI devices.** On aarch64, Linux normally assigns new addresses at
  boot. The property `linux,pci-probe-only` of the host bridge prevents this.
- **Random data.** Linux initialises its random number generator from `rng-seed`, at the start of
  the boot. There is no `kaslr-seed`, so Linux does not randomise its own address. The same applies
  to an uncompressed kernel on x86-64.
- **An invalid structure is impossible.** The format requires that all nodes are closed, and that
  properties precede child nodes. The nodes are values in memory, which cannot violate these rules.
- **A shared cache has one node.** Each vCPU refers to its next cache. References to the same node
  tell Linux that vCPUs share a cache.
- **No address is defined here.** The caller, which also creates the devices, passes them all.

## How it fails

- **The tree exceeds 2 MiB,** the limit of Linux. The crate returns an error, and the VM does not
  start. The length of the command line is limited, so only a very large number of vCPUs could cause
  this.
- **The guest overwrites the tree.** Only the guest is affected, because Kiln never reads it. Kiln
  writes a new tree when the VM restarts.
- **The guest has no driver for a device.** Linux ignores the node. For example, Linux 6.18 finds
  `VMClock` only through ACPI, but `VMGenID` also through a device tree.

## Compared with Firecracker and Cloud Hypervisor

| | Kiln | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---|---|---|
| Contents | all devices, or a reference to EFI tables | all devices | all devices, or a reference to EFI tables |
| Implementation | own encoder | the crate `vm-fdt` | the crate `vm-fdt` |
| Addresses of PCI devices | assigned by the VMM | assigned again by Linux | assigned again by Linux |
| Random data | yes | yes | no |
| Processor caches | yes | yes | yes, but no matching `CLIDR_EL1` on Linux 6.3 and later |
| Performance counters, NUMA | no | no | yes |

## Code map

| File | Contents |
|---|---|
| `lib.rs` | `Hardware`, `Platform` and `BootParameters`, and `encode`, which returns the flattened tree |
| `tree.rs` | nodes and properties in memory |
| `blob.rs` | the flattened format |
| `nodes.rs` | the root node, the boot parameters and the RAM |
| `nodes/processors.rs` | the vCPUs, PSCI, the hypervisor and the timer |
| `nodes/caches.rs` | the processor caches |
| `nodes/interrupts.rs` | the interrupt controller |
| `nodes/pci.rs` | the PCI host bridge |
| `nodes/platform_devices.rs` | all other devices |

## Tests

```bash
cargo test -p kiln-device-tree    # on Linux
```

- A property test encodes arbitrary trees, parses the result, and compares it with the original.
- Further tests check the values of important properties, and that each reference has a target.
- `crates/kiln-boot/tests/linux/aarch64.rs` boots Linux with a device tree on KVM.

## Design decisions

- [0114](../../docs/decisions/0114-aarch64-direct-boot.md): direct boot on aarch64
- [0136](../../docs/decisions/0136-acpi-on-aarch64.md): ACPI on aarch64
- [0153](../../docs/decisions/0153-processor-caches-of-aarch64-guests.md): processor caches
