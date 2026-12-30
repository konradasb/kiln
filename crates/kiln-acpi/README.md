# kiln-acpi

ACPI tables that describe the virtual hardware to the guest.

**Used by** `kiln-vmm` · **Linux only** · **No `unsafe`**

## The problem

A guest kernel has to know its hardware: how many processors exist, how interrupts are delivered,
where the PCI bus is, how to power off. On a PC, the firmware provides this information. Kiln boots
a kernel directly, without firmware, so the VMM has to provide it. UEFI firmware in a VM also passes
on the tables of the VMM.

The information is essential. Without it, Linux finds the PCI bus, but not the interrupt controller.
Timers then never fire, and the first `sleep` in the guest never returns.

An aarch64 guest receives the information in a device tree instead
([`kiln-device-tree`](../kiln-device-tree/README.md)), unless its VM supports hotplug. Linux on
aarch64 supports the hotplug of vCPUs only with ACPI. The hotplug of PCI devices has fixed delays
without ACPI.

## Background: ACPI

**ACPI** is the standard with which PC firmware describes the hardware to an operating system. The
description consists of tables in memory. A table has a signature of four letters, a length and a
checksum. The kernel starts at a root pointer and follows the addresses.

**The namespace** is a special table. It contains a tree of devices in a bytecode (AML), which the
kernel interprets. It can contain methods that the kernel calls, for example after an interrupt.

**Hardware-reduced ACPI** is a profile for machines without the power management registers of a PC.
Events such as the power button are then normal interrupts, and a *generic event device* in the
namespace assigns them to devices.

## How it works

`kiln-vmm` passes a description of the platform (`Platform`), and this crate writes the tables to
guest memory before the first boot:

```mermaid
flowchart LR
    rsdp["RSDP<br>root pointer<br>at 0xe0000"] --> xsdt["XSDT<br>list of tables"]
    xsdt --> fadt["FADT<br>reset, power-off"]
    xsdt --> madt["MADT<br>vCPUs, I/O APIC"]
    xsdt --> mcfg["MCFG<br>PCI configuration space"]
    fadt --> dsdt["DSDT<br>namespace"]
```

The namespace describes the devices that the guest cannot discover:

| Name | Device |
|---|---|
| `PCI0` | the PCI host bridge, with the address range for device registers |
| `RSVD` | reservation of the PCI configuration space, which Linux requires |
| `COM1` and others | the serial port and other platform devices |
| `C000` and others | the vCPUs, on aarch64 or with hotplug of vCPUs |
| `PWRB` | the power button |
| `VCLK`, `VGEN` | the VM identity ([`kiln-identity`](../kiln-identity/README.md)) |
| `EVNT` | the generic event device |
| `SL01` to `SL31` | the PCI slots, only in a VM with hotplug of devices |

- **Virtio devices are not listed.** The guest discovers them on the PCI bus. The tables therefore
  do not change when a device is added. With hotplug, the namespace lists all slots of the bus,
  whether they contain a device or not.
- **No address is defined twice.** The crate contains no addresses of devices. They all come from
  `kiln-vmm`, which also creates the devices.
- **On x86-64, the location is that of PC firmware,** the 128 KiB below 1 MiB. Kernels never use
  this range as RAM. It is sufficient for about 8,000 vCPUs. On aarch64, the tables are in the first
  2 MiB of RAM, and the guest finds them through EFI ([`kiln-efi`](../kiln-efi/README.md)).
- **On aarch64, other tables describe the processors.** The MADT contains the GIC, the GTDT the
  timer of the vCPUs, and the IORT the assignment of PCI interrupts to the interrupt translation
  service. A hypervisor can have a GICv2m frame instead of this service. The frame is an entry of
  the MADT, and needs no IORT. The PPTT contains the topology of the vCPUs and the caches of the
  host's CPU ([`kiln-cpu-caches`](../kiln-cpu-caches/README.md)), if the host kernel knows them.
  There are no registers for reset and power-off, because Linux uses the firmware interface PSCI.
- **The encoder is minimal.** The namespace needs only about twenty AML operations, so `aml.rs`
  implements these instead of the whole language.

**Example: the power button.** `kiln stop` raises interrupt 5. The guest's kernel calls the method
`_EVT` of `EVNT` with this number. The method notifies `PWRB`, and the driver of the button starts a
shutdown.

**Example: a new disk.** Kiln connects the disk to a free slot, sets the bit of the slot in a
register, and raises interrupt 7. `_EVT` calls the method `SCAN` of `PCI0`. It reads the register,
which clears it, and notifies the slot. The PCI driver of the guest then probes the slot:

```mermaid
sequenceDiagram
    participant K as Kiln
    participant A as ACPI code of the guest
    participant D as PCI driver of the guest
    K->>A: interrupt 7
    A->>K: SCAN reads the new and the requested slots
    A->>D: Notify(SL05, 1): check the slot
    D->>K: read the configuration space, start the device
    Note over K,D: later, a client removes the disk
    K->>A: interrupt 7
    A->>K: SCAN reads the slots again
    A->>D: Notify(SL05, 3): release the device
    D->>A: _EJ0 of SL05
    A->>K: write the slot to the eject register
```

**Example: an additional vCPU.** The MADT describes all possible vCPUs, and marks those that the
guest cannot use yet as *online capable*. The guest kernel reserves memory for them at boot. Each
vCPU has a register of one byte. Kiln sets the flags *usable* and *new* in it, and raises interrupt
3. `_EVT` calls the method `CSCN`, which clears the flag *new* and notifies the device of the vCPU.
The processor driver then reads the status `_STA`, which depends on the flag *usable*, and registers
the vCPU. The removal of a vCPU takes the same path as the removal of a disk.

## How it fails

- **An address does not fit in its field,** or the number of vCPUs is too large. The crate returns
  an error, and the VM does not start. With the constants of Kiln, neither can occur.
- **The guest overwrites the tables.** They are normal guest memory. Only the guest is affected,
  because Kiln never reads them. Kiln writes them again when the VM restarts.

## Compared with Firecracker and Cloud Hypervisor

This table describes Firecracker 1.19.0 and Cloud Hypervisor 55.0 on x86-64.

| | Kiln | Firecracker | Cloud Hypervisor |
|---|---|---|---|
| Implementation | own encoder | own encoder | the crate `acpi_tables` |
| Profile | hardware-reduced | hardware-reduced | hardware-reduced |
| Power button | yes | no | yes |
| PCI hotplug | ACPI slots, optional | no; PCI Express root ports | ACPI slots |
| vCPU hotplug | a register for each vCPU, optional | no | a selector and shared registers |
| NUMA tables | no | no | yes |

A client of Firecracker shuts a guest down by sending Ctrl-Alt-Del to an emulated keyboard. The
guest needs a keyboard driver for this, and must interpret the keys as a shutdown.

## Code map

| File | Contents |
|---|---|
| `lib.rs` | `Platform`, and `write`, which creates all tables |
| `table_area.rs` | the placement of the tables in guest memory |
| `table.rs`, `root.rs` | headers, checksums, RSDP and XSDT |
| `fixed.rs` | FADT |
| `interrupts.rs`, `interrupts/` | MADT, for each architecture |
| `timer.rs`, `message_routing.rs` | GTDT and IORT, only for aarch64 |
| `cache_topology.rs` | PPTT, only for aarch64 |
| `pci.rs` | MCFG |
| `namespace.rs` | DSDT |
| `slots.rs` | the PCI slots in the DSDT, and the method for their events |
| `processors.rs` | the vCPUs in the DSDT, and the method for their events |
| `resources.rs` | addresses, ports and interrupts of the devices in the DSDT |
| `aml.rs` | the AML encoder |

## Tests

```bash
cargo test -p kiln-acpi    # on Linux
```

The tests parse the tables from guest memory, starting at the root pointer, and verify all
checksums. The AML encoder is compared with the output of the ACPICA compiler.
`crates/kiln-vmm/tests/linux_guests/acpi.rs` boots Linux with the tables.

## Design decisions

- [0017](../../docs/decisions/0017-what-the-acpi-tables-say.md): the contents of the tables
- [0036](../../docs/decisions/0036-the-power-button.md): the power button
- [0056](../../docs/decisions/0056-how-a-guest-learns-that-it-is-a-copy.md): the VM identity
- [0135](../../docs/decisions/0135-pci-hotplug.md): PCI hotplug
- [0136](../../docs/decisions/0136-acpi-on-aarch64.md): ACPI on aarch64
- [0137](../../docs/decisions/0137-vcpu-hotplug.md): vCPU hotplug
- [0153](../../docs/decisions/0153-processor-caches-of-aarch64-guests.md): CPU caches of aarch64
  guests
