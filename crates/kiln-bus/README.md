# kiln-bus

Dispatch of guest MMIO and port I/O to devices.

**Used by** `kiln-pci`, `kiln-devices`, `kiln-interrupts`, `kiln-vmm`, `kiln-acpi`,
`kiln-device-tree`, `kiln-efi`, `kiln-identity`, `kiln-passthrough`, `kiln-virtio` · **Any operating
system** · **No `unsafe`**

## The problem

A guest accesses its devices by address. When a vCPU reads or writes an address without memory, KVM
stops the vCPU and returns to the VMM with the address, the length and the data. The VMM has to find
the device at this address.

The guest controls all of these values. An access can hit no device, or start inside a device and
end outside it. This crate handles these cases once, so that no device has to.

Such an access is slow in any VMM, because the processor has to leave the guest. On an Intel Pentium
J5040, a port access that Kiln emulates takes 3.37 µs (median of 15 interleaved runs, [decision
0020](../../docs/decisions/0020-system-calls-of-each-thread.md)). The search on the bus is a small
part of it.

## Background: MMIO and port I/O

**Memory-mapped I/O (MMIO).** Most devices have registers at memory addresses. A driver uses normal
load and store instructions, and the hardware routes them to the device.

**Port I/O** is a second address space of 65,536 ports on x86, with instructions of its own (`in`
and `out`). Old devices such as the serial port use it. Arm has no port I/O.

**An address without a device** returns ones on a physical PC, because no device drives the lines of
the bus. Drivers and firmware use this to detect missing devices.

## How it works

A `Bus` is one address space. It stores the devices with their ranges, sorted by address, and finds
a device by binary search.

```mermaid
flowchart LR
    guest["vCPU: read 4 bytes<br>at 0xd000_0010"] --> kvm["KVM exits to Kiln"]
    kvm --> bus["Bus: find the range<br>that contains all 4 bytes"]
    bus -->|found| device["device.read(offset 0x10)"]
    bus -->|not found| ones["0xff 0xff 0xff 0xff"]
```

- **A device receives offsets into its own range.** It does not need to know its address, which the
  guest can change for PCI devices.
- **An access reaches a device only if it is entirely within the device's range.** Otherwise a read
  returns ones, and a write is ignored.
- **The bus is not locked during an access.** It is locked only for the search. A slow device
  therefore does not block accesses of other vCPUs to other devices, and a device can be moved or
  removed at any time.
- **Devices synchronise themselves.** Several vCPUs can call one device at the same time, so each
  device decides what it has to lock.

**Fast paths avoid the bus.** KVM converts writes to the doorbell of a virtqueue into an event
(`KVM_IOEVENTFD`), and a guest reads the configuration of a virtio device directly from memory
([decision 0029](../../docs/decisions/0029-configuration-spaces-as-memory.md)). The bus is used
mainly while drivers initialise their devices, and for the serial port.

## How it fails

- **Overlapping or invalid ranges.** `Bus::insert` returns an error that names both ranges. For the
  fixed devices of a VM, this would be a bug in Kiln. For the address registers of a PCI device, the
  guest can cause it, and `kiln-pci` handles the error.
- **Accesses at the end of the address space.** All arithmetic is checked, and such an access counts
  as one without a device.

## Compared with Firecracker and Cloud Hypervisor

This table describes Firecracker 1.19.0 and Cloud Hypervisor 55.0.

| | Kiln | Firecracker | Cloud Hypervisor |
|---|---|---|---|
| Data structure | sorted list | B-tree | B-tree |
| Bus lock during an access | not held | held for reading | not held |
| Device lock during an access | up to the device | held by the bus | up to the device |

## Code map

| File | Contents |
|---|---|
| `lib.rs` | exports |
| `bus.rs` | `Bus`, `BusRange` and the trait `BusDevice` |

`crates/kiln-vmm/src/machine/` creates the two buses of a VM.

## Tests

```bash
cargo test -p kiln-bus
cargo xtask prove
```

A property test adds devices with arbitrary ranges and compares each address with a simple table.
Other tests cover accesses across the end of a range and at the end of the address space.

`bus/proofs.rs` proves with Kani that an access reaches a device only if the access is entirely in
its range, and that no two devices share an address. The bus has three devices at any addresses.
