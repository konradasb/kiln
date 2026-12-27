# 0017: ACPI table contents

**Context.** Without ACPI tables, Linux finds the PCI bus but neither the I/O APIC nor the local APIC
timer, so sleeps never end. Firecracker and Cloud Hypervisor both write ACPI tables: Firecracker with
a small implementation of its own, Cloud Hypervisor with the `acpi_tables` crate.

**Choice.**

- `kiln-acpi` writes the tables. It is a few hundred lines with no dependencies, and the only parts
  of the ACPI namespace language (AML) that Kiln needs are names, strings and buffers.
- The tables use the hardware-reduced ACPI profile, which has none of the PC power management
  registers. Kiln has none of those registers.
- The tables describe only what a guest cannot discover itself. Virtio devices are on the PCI bus,
  so they are not listed.
- The tables occupy the 128 KiB ending at the 1 MiB boundary, where firmware places them. The memory
  map reserves that region anyway, a kernel that is not told the tables' address finds them there,
  and the region is large enough for some 8,000 vCPUs.
- `kiln-vmm` fills in the tables from the device constants, so no address is defined twice.
- A guest resets through the ACPI reset register, which is the keyboard controller port. The tables
  declare that there is no keyboard, so that no kernel waits for one.

**Checked** with the ACPICA disassembler and compiler, which report no errors, and by booting Linux
in `linux_guests/acpi.rs`.

**Later.** The power button was added in [decision 0036](0036-the-power-button.md). vCPU and device
hotplug and NUMA will each add their own tables or entries.
