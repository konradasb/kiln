# kiln-passthrough

Passthrough of PCI devices of the host: a guest controls a device with its own driver, and the
device accesses the guest memory without the host.

**Used by** `kiln-vmm` · **Uses** `kiln-hypervisor`, `kiln-interrupts`, `kiln-memory`, `kiln-pci` ·
**Linux only** · **`unsafe`** in `requests.rs`

## The problem

A virtio device is software of the host. Each request of the guest passes through a queue, a thread
of Kiln and the kernel of the host before it reaches the hardware. Some guests need the hardware
itself: its full speed, or functions that virtio does not have, such as those of a GPU.

A guest that controls hardware is dangerous for two reasons. A PCI device can read and write any
memory of the host, and its driver tells it which. Its configuration registers affect the bus that
other devices also use. This crate gives the guest as much of the device as possible without these
two powers.

[The guide](../../docs/pci-passthrough.md) shows how to prepare a host and use a device.

## Background

**DMA and the IOMMU.** A device transfers data with direct memory access: the driver writes an
address into a register, and the device reads or writes the memory there. The driver of a guest
writes addresses of the guest. The IOMMU is a page table for devices. It translates these addresses
to those of the host, and refuses all others.

**Pinned memory.** A device cannot wait for a page fault. The host kernel therefore allocates all of
the guest memory in advance and does not move it. A VM with a device occupies its full memory size
from the start.

**VFIO.** The driver `vfio-pci` of the host kernel replaces the normal driver of a device, and gives
a process access to its registers and interrupts. The kernel has two interfaces:

| | Container (legacy) | iommufd |
|---|---|---|
| Files | one per IOMMU group in `/dev/vfio`, and `/dev/vfio/vfio` | one per device in `/dev/vfio/devices`, and `/dev/iommu` |
| Kernel | all | since Linux 6.6, if configured |

**IOMMU groups.** The IOMMU cannot always distinguish devices, for example behind a bridge that
forwards requests between them. Such devices form a group. The kernel gives a process either all
devices of a group or none.

**BARs.** The registers of a device are ranges of the physical address space. The base address
registers (BARs) contain their starts, which the guest can change.

## How it works

```mermaid
flowchart LR
    subgraph guest [Guest]
        D[driver]
        M[memory]
    end
    subgraph kiln [Kiln]
        F[PassedThroughFunction]
        S[DmaSpace]
    end
    subgraph host [Host kernel]
        V[vfio-pci]
        I[IOMMU]
        K[KVM]
    end
    P[PCI device]
    D -- "BARs, without a VM exit" --> P
    D -- "configuration space, MSI-X table" --> F --> V --> P
    S -- "guest memory" --> I
    P -- DMA --> I --> M
    P -- interrupts --> V -- "eventfd or posted" --> K --> D
```

- **The configuration space.** Each access of the guest exits to Kiln. Most registers are those of
  the device, and the host kernel protects the ones that affect the host. Kiln provides three kinds
  of registers itself: the BARs, because the guest has other addresses than the host; the control
  registers of the interrupts; and the power state. It removes capabilities that the guest cannot
  use from the list.
- **The BARs.** Kiln maps the registers of the device into the guest, so an access causes no exit.
  The pages with the MSI-X table are not mapped. When the guest moves a BAR, the mapping moves too.
- **Interrupts.** The device signals an event for each message. KVM converts the event into an
  interrupt of the guest without Kiln.
- **The interrupt pin.** Without messages, the device has one level-triggered interrupt. The host
  kernel masks it with each signal. KVM reports to Kiln when the guest has handled the interrupt,
  and Kiln removes the mask ([decision 0204](../../docs/decisions/0204-interrupt-pins.md)). This
  works on x86-64 only.
- **DMA.** `DmaSpace` maps the guest memory into the IOMMU at the addresses of the guest. It also
  maps the blocks of memory that virtio-mem adds, and unmaps them before their removal.

- **DMA between devices.** A network card can write directly into the memory of a GPU. For this, the
  IOMMU also has to translate the addresses of registers. If a VM has several devices,
  `PeerMemoryController` maps the registers for the devices whenever it maps them for the vCPUs. A
  container accepts the mapping in the process of Kiln. An iommufd needs a DMA buffer of the device,
  which Linux 6.19 introduced. The pages with the MSI-X table are excluded here too.

### Addresses of large registers

The address of a BAR is a multiple of its size. A GPU can have a BAR of 128 GiB, which does not fit
below 4 GiB. `BarSpace` therefore has two ranges: one below 4 GiB for 32-bit BARs, and one above the
RAM for 64-bit BARs. The caller selects the second range, because it depends on the memory of the
guest and on the physical address size of the processor.

### Reboots

At a reboot, Kiln returns the memory of the guest to the host, and the next guest starts with other
pages. A device that still had access to the old pages would write into memory that belongs to
someone else. Therefore the order is fixed:

1. The vCPUs have stopped.
2. Each device is disconnected from its interrupts, and reset.
3. The IOMMU mappings end.
4. The memory is returned.
5. The next guest is loaded. The mappings are created before its first instruction.

### Hotplug

`DmaSpace::attach` can also add a device to a running guest, and `DmaSpace::detach` removes one:

- **The first device maps the whole guest memory** in the IOMMU. The kernel pins each page, so the
  caller allocates the pages first, with several threads. The guest runs in the meantime.
- **Later devices** use the existing mappings.
- **After the last device,** the kernel removes the mappings and unpins the pages.
- **A failure leaves no traces.** A device that cannot be opened is returned to the host, also if
  the kernel has already mapped the memory.

## How it fails

| Event | Result |
|---|---|
| The device is not bound to `vfio-pci`, or its group is in use | KILN-E0427 when the VM is created, with the commands to run |
| Another VM has the device | KILN-E0428 when the VM is created |
| The process may not lock the guest memory | KILN-E0429 when the VM starts |
| The guest disables the BARs, and then accesses them | Reads return ones, and writes have no effect. Without the removal of the mapping, the access would end the VM with a bus error |
| The guest puts the device to sleep | The guest reads the new power state. The device stays awake, because an access to a sleeping device would also be a bus error |
| The device or its firmware returns invalid capabilities | The capability is hidden. A loop in the list ends |
| The host cannot plug or unplug memory for both the vCPUs and the devices | The first half of the change is undone. If this fails too, the VM ends with KILN-E0104 |
| DMA to an address outside the guest memory | The IOMMU refuses it, and the host kernel logs a fault |

## Compared with Firecracker and Cloud Hypervisor

| | Kiln | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---|---|---|
| State | supported | developer preview | supported |
| iommufd | yes | no | yes |
| Interrupts | MSI-X, MSI, INTx on x86-64 | MSI-X | MSI-X, MSI, INTx |
| Memory hotplug with a device | yes | no | yes |
| Added to a running VM | yes | yes | yes |
| VFIO migration | no | no | yes |
| Access between devices | yes | no | yes |

## Code map

| File | Contents |
|---|---|
| `dma_space.rs` | the guest memory in the IOMMU |
| `dma_space/peer_registers.rs` | the registers in the IOMMU, for the other devices |
| `vfio_function.rs` | the registers, interrupts and reset of a device |
| `requests/device.rs` | the ioctls for the registers, interrupts and reset of a device |
| `requests/dma.rs` | the ioctls for containers and iommufd |
| `host_function.rs` | the trait that separates the guest side from VFIO |
| `configuration.rs` | the configuration space; `capabilities.rs`: its capabilities |
| `interrupts.rs` | MSI-X and MSI |
| `pin_interrupt.rs` | INTx |
| `bar_space.rs` | the initial addresses of the BARs |
| `function.rs` | the device on the PCI bus of the guest |
| `model.rs` | a simulated device for the tests |

[`kiln-vfio-files`](../kiln-vfio-files/README.md) finds and opens the files of a device, and
explains what is missing.

**Tests.** `cargo test -p kiln-passthrough` runs the guest side with a simulated device on Linux,
and the hotplug of memory with simulated failures of the host.
The fuzz target `passthrough` gives a guest devices with arbitrary configuration spaces and BARs. It
checks that no mapping of registers remains while the device has disabled its BARs, and that no
write to a register of Kiln reaches the device. The tests with a real device are in
`crates/kiln-vmm/tests/linux_guests/host_devices.rs`. They need a device that is bound to
`vfio-pci`, and are skipped without one.

**Decisions.** [0203](../../docs/decisions/0203-pci-passthrough.md) PCI passthrough;
[0204](../../docs/decisions/0204-interrupt-pins.md) interrupt pins.
