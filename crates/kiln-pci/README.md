# kiln-pci

PCI bus: configuration space, BARs and MSI-X.

**Used by** `kiln-virtio`, `kiln-passthrough`, `kiln-vmm` · **Uses** `kiln-bus`, `kiln-hypervisor`,
`kiln-interrupts`, `kiln-memory`, `kiln-units` · **Linux only** · **No `unsafe`**

## The problem

A guest finds its devices by reading registers. Linux makes some 600 accesses to PCI configuration
spaces while it boots. If the VMM emulates each access, the vCPU stops each time. Through the
classic I/O ports, an access takes two VM exits of about 5 µs each on an Intel Pentium J5040, so all
of them take about 6 ms. A cold boot takes 116 ms in total.

`kiln-pci` lets the guest read these registers from memory, without a VM exit.

## Background: PCI for virtual devices

A PCI **function** is what a driver binds to, such as a network card. The guest sees three things of
each function:

- **The configuration space**: 4 KiB with the identity of the device, a list of its capabilities,
  and the addresses that the guest assigns to it. With ECAM (Enhanced Configuration Access
  Mechanism), the spaces of all functions are at fixed physical addresses, 4 KiB apart.
- **BARs** (base address registers): each holds the address at which the device's own registers
  appear. The guest can move them.
- **MSI-X**: a table in which the guest writes an address and a value for each interrupt. The device
  raises the interrupt by writing the value to the address. No interrupt lines are shared.

KVM implements none of them. A guest access to an address without memory is a **VM exit**: KVM stops
the vCPU and passes the access to the VMM. KVM can map memory read-only for a guest
(`KVM_MEM_READONLY`). Reads then run at memory speed, and only writes exit.

Each such mapping is a **memory slot** of KVM. Adding or removing one takes 0.11 to 0.16 ms, because
KVM waits until no vCPU uses the old set of slots.

## How it works

There is one bus with 32 slots and one function in each. Slot 0 has the host bridge, and the other
31 are for devices.

```mermaid
flowchart LR
    G[guest] -->|read| P[configuration page, read-only memory]
    G -->|write, VM exit| C[ConfigurationMemory] --> B[PciBus] --> F[Function: a virtio device]
    F -->|new content| P
    G -->|BAR access, VM exit| W[BarWindow] --> B
    F --> M[Msix] -->|message| K[KVM raises the interrupt]
```

**Configuration pages.** The guest reads a copy of each configuration space. A write exits to the
VMM, which passes it to the function and refreshes the copy before the vCPU continues. The copy is
therefore always current. A page is mapped at one of these times:

| VM | Page mapped | Reason |
|---|---|---|
| Created | before the first vCPU runs; for a few slots even before the first request | the guest will read all spaces at once |
| Restored or forked | on the first read | the guest found its devices long ago, and rarely reads the space again |

Some functions have a **live** configuration space, in which a read has an effect or the content
changes by itself. virtio has such a register window (`VIRTIO_PCI_CAP_PCI_CFG`). Once a driver uses
it, the bus removes the page for good, and each read exits.

**BARs.** The guest assigns them within a range of 512 MiB that `PciBus` owns, or within a second
range above the RAM, which exists for PCI devices of the host with large BARs. If two overlap, the
one that was there first keeps the addresses.

**MSI-X.** A device thread raises the interrupt of a vector with a signal
([`kiln-interrupts`](../kiln-interrupts)), and never reads the table. If the guest masks a vector,
an interrupt remains pending until the vector is unmasked.

## How it fails

- **The guest accesses a slot, bus or function that does not exist**: reads return all ones, as on
  real hardware, and writes have no effect.
- **The guest moves a BAR out of the range or onto another BAR**: it can no longer reach the device.
  No other guest is affected.
- **KVM refuses a memory slot**: the bus logs a warning, and each read of that space exits to the
  VMM. The device works.
- **KVM refuses an interrupt route**: the bus logs an error. The guest does not receive that
  interrupt.
- **A snapshot contains invalid values**: the number of MSI-X vectors is limited to 2,048, as in the
  PCI specification.

## Compared with Firecracker and Cloud Hypervisor

| | Kiln | Firecracker | Cloud Hypervisor |
|---|---|---|---|
| Devices on PCI | always | optional (`--enable-pci`), otherwise virtio over MMIO | always |
| Configuration reads | from memory, no exit | VM exit | VM exit |
| Access methods | ECAM; also I/O ports for a VM with firmware | I/O ports and ECAM | I/O ports and ECAM |
| PCI hotplug | ACPI slots | yes, behind root ports | ACPI slots |
| PCI segments | 1 | 1 | up to 96 |

If the I/O ports exist, Linux prefers them to ECAM for the first 256 bytes. Kiln therefore has them
only in a VM with UEFI firmware, which finds the devices through these ports.

## Code map

| File | Contents |
|---|---|
| `bus.rs` | the bus: slots, BAR addresses, and when a configuration page is mapped |
| `bus/bar_window.rs` | the address ranges for BARs |
| `bus/host_bridge.rs` | the host bridge |
| `configuration.rs` | a configuration space with its writable bits and its capabilities |
| `configuration_access.rs` | ECAM and the I/O ports: from an address to a slot and a register |
| `configuration_page.rs` | the read-only copy of a configuration space |
| `msix.rs` | the MSI-X table, masking and pending vectors |
| `shown_memory.rs` | read-only memory for tests without KVM |

## Tests

```bash
cargo test -p kiln-pci    # on Linux
cargo xtask prove
```

- Unit tests are next to the code. A property test makes arbitrary writes to a configuration space
  and compares the page with the function after each.
- The fuzz target `registers` in `fuzz/src/registers.rs` does the same with virtio devices on the
  bus.
- The modules `proofs` prove with Kani, for any access of at most 4 bytes, that a write changes only
  writable bits and that a BAR stays aligned. They also prove that each ECAM address leads to one
  register, that each accepted BAR is entirely in a window, and that an access to the MSI-X table
  covers the registers at its offset.

## Design decisions

- [0029](../../docs/decisions/0029-configuration-spaces-as-memory.md): configuration spaces as
  read-only memory
- [0044](../../docs/decisions/0044-virtio-over-pci-only.md): virtio over PCI only
- [0095](../../docs/decisions/0095-work-deferred-until-after-the-create-response.md): configuration
  pages mapped before the first request
- [0108](../../docs/decisions/0108-fork-latency.md): configuration pages of restored and forked VMs
- [0169](../../docs/decisions/0169-fewer-exits-during-a-linux-boot.md): fewer exits during a boot
- [0201](../../docs/decisions/0201-uefi-firmware.md): the I/O ports, 32-bit BARs and the host bridge
  ID for firmware
