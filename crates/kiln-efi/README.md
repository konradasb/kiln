# kiln-efi

EFI system table through which an aarch64 guest finds ACPI tables without firmware.

**Used by** `kiln-boot`, `kiln-device-tree`, `kiln-vmm` · **Linux only** · **No `unsafe`**

## The problem

On aarch64, Linux learns about its hardware either from a device tree or from ACPI tables. Kiln
normally uses a device tree ([`kiln-device-tree`](../kiln-device-tree/README.md)). With a device
tree, however, the only way to hotplug a PCI device is that of physical PCI Express slots, which has
fixed delays in Linux: more than 100 ms for a new device, and 5 s for a removal. With ACPI, neither
delay exists.

Linux on aarch64 accepts ACPI tables only from EFI firmware. Real firmware is a program of its own,
which has to run before the kernel. This crate writes the few data structures that the kernel reads
from the firmware, so that Kiln still boots the kernel directly.

## Background: EFI

**EFI** (or UEFI) is the standard interface between firmware and operating systems. A boot loader
calls its functions while the firmware runs. A kernel needs only three parts of it afterwards:

- **The system table** is the root. It refers to other tables by unique IDs. One of these is the
  root pointer of the ACPI tables.
- **The memory map** is a list of all memory regions with their purpose. It replaces the description
  of the RAM in the device tree.
- **The runtime services** are functions of the firmware that the running kernel can call, for
  example to read the time or to change a boot setting.

A Linux kernel contains a small boot loader, the *EFI stub*. The stub obtains these addresses from
the firmware, and passes them to the kernel proper in the node `chosen` of a device tree. This
interface is documented in the kernel (`Documentation/arch/arm/uefi.rst`).

## How it works

Kiln takes the place of the stub. The device tree contains only `chosen`, because Linux ignores the
ACPI tables if the tree describes any hardware:

```mermaid
flowchart LR
    tree["device tree<br>only chosen"] --> system["system table"]
    tree --> map["memory map"]
    system --> acpi["ACPI root pointer<br>(kiln-acpi)"]
    system --> services["runtime services"]
    services --> time["GetTime"]
    time --> clock["clock device<br>(kiln-devices)"]
```

The memory map of a guest with 512 MiB of RAM:

| Range | Purpose |
|---|---|
| 0x0904_0000, 64 KiB | the registers of the clock |
| 4 GiB, 1 MiB | free RAM, which contains the device tree |
| 4 GiB + 1 MiB, 64 KiB | the tables and the code of this crate |
| 4 GiB + 1 MiB + 64 KiB, 512 KiB | the ACPI tables |
| the rest | free RAM, which contains the kernel |

- **The time comes from a function.** Linux has no ACPI driver for a real-time clock on aarch64.
  Without the function, the guest would start in 1970. `GetTime` consists of 11 instructions, which
  copy 16 bytes from a device of Kiln. The device already returns the time in the format of EFI.
- **All other functions return "unsupported".** A separate table also declares this. Linux therefore
  resets the VM and powers it off through PSCI, as with a device tree.
- **An empty list of reservations.** The driver of the interrupt controller registers its memory in
  this list, and prints a warning if the list is missing.
- **The name of the machine** is in a small SMBIOS table. systemd recognises the VM by this name.
  Without it, services for VMs do not start, such as the guest agent of Kiln.
- **Regions are aligned to 64 KiB,** the largest page size of aarch64. The kernel can map only whole
  pages.

## How it fails

- **The tables do not fit, or the RAM is too small.** The crate returns an error, and the VM does
  not start.
- **The guest overwrites the tables or the code.** Only the guest is affected. The code runs in the
  guest, with the privileges of its kernel, and Kiln never reads the tables. Kiln writes them again
  when the VM restarts.
- **The kernel is built without `CONFIG_EFI` or `CONFIG_ACPI`.** It finds no hardware, and does not
  print anything. The kernels of the common distributions have both options.

## Compared with Firecracker and Cloud Hypervisor

| | Kiln | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---|---|---|
| ACPI on aarch64 | with hotplug | no | yes |
| EFI tables without firmware | yes | no | yes |
| Time of day at boot | from `GetTime` | from a PL031 in the device tree | none with ACPI |

## Code map

| File | Contents |
|---|---|
| `lib.rs` | `Description`, and `write`, which places all structures |
| `system_table.rs` | the system table and the tables with unique IDs |
| `machine_name.rs` | the SMBIOS table with the name of the machine |
| `memory_map.rs` | the memory map |
| `runtime_services.rs` | `GetTime` and the unsupported functions |
| `table_header.rs` | the common header and its checksum |

## Tests

```bash
cargo test -p kiln-efi    # on Linux
```

- The tests follow the addresses from the system table to the ACPI root pointer and the functions.
- A property test verifies that the memory map covers the RAM exactly once.
- `crates/kiln-vmm/tests/linux_guests/acpi.rs` boots Linux with the tables, which sets its clock.

## Design decisions

- [0136](../../docs/decisions/0136-acpi-on-aarch64.md): ACPI on aarch64
