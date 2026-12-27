# 0136: ACPI on aarch64 for hotplug

**Context.** Decision 0135 introduced the hotplug of PCI devices through ACPI, on x86-64 only. The
aarch64 machine has a device tree (decision 0114). With a device tree, Linux 6.18 supports PCI
hotplug only through PCI Express root ports.

**Options.**

1. **PCI Express root ports,** like Firecracker. The driver `pciehp` has fixed delays. It waits for
   20 ms and another 100 ms after a new device appears, as the specification of the link requires.
   It also waits for 5 s before it releases a device, because a person could cancel the request with
   a second press of the attention button. In addition, `kiln-pci` would need several buses and
   bridges, whose registers the guest controls.
2. **ACPI tables,** as on x86-64. The registers and the logic for hotplug already exist. Linux finds
   the tables only through EFI, without which it ignores them.

**Choice.** Option 2, and only for a VM with `lifecycle.hotplug`. All other VMs keep their device
tree.

1. **EFI tables without firmware.** The new crate `kiln-efi` writes the system table and the memory
   map. The device tree refers to them, and contains nothing but the boot parameters. This is the
   documented interface between the EFI stub of Linux and the kernel. Cloud Hypervisor uses it, too.
2. **The time from an EFI function.** Linux has no ACPI driver for a real-time clock on aarch64. The
   tables therefore contain the function `GetTime` as machine code. It copies the time from a new
   device of Kiln, which returns it in the format of EFI. The guest of Cloud Hypervisor receives no
   time of day when it uses ACPI.
3. **One description of the addresses.** The ACPI description is derived from that for the device
   tree. All devices have the same addresses and interrupts in both.
4. **The power button is an ACPI event,** as on x86-64, instead of a line of a GPIO controller.

5. **A name of the machine** (added with [0191](0191-compressed-aarch64-kernels.md)). systemd
   recognises a VM on aarch64 only by its SMBIOS tables or by the node `hypervisor` of a device
   tree. Without them, it did not start services with `ConditionVirtualization=vm`, such as the
   guest agent. `kiln-efi` therefore writes an SMBIOS table with the manufacturer and the name. A VM
   without hotplug has the node instead.

**Measured** with an idle Linux 6.18 guest with 2 vCPUs, medians of 40 runs. The Apple M4 runs Kiln
in a Linux VM, so the guest is nested there. All times are from the request to the VMM.

| | Apple M4, nested | Fixed delay of `pciehp` |
|---|---:|---:|
| A guest program finds a new disk | 30 ms | 120 ms |
| The guest has released a disk | 43 ms | 5 s |

**Consequences.**

- The snapshot format has an optional field for the hotplug registers on aarch64, as on x86-64.
- The guest kernel needs `CONFIG_EFI` and `CONFIG_ACPI`, and `CONFIG_ACPI_BUTTON` for `kiln stop`.
  The kernels of the common distributions have them.
- Linux supports the hotplug of vCPUs on aarch64 only with ACPI, so a later change can build on this
  decision.

**Rejected.**

- *ACPI for every VM on aarch64.* Linux interprets the namespace during the boot. A guest without
  hotplug would pay for this without a benefit.
- *Both descriptions at once.* Linux uses the ACPI tables only if the device tree describes no
  hardware.
- *Preserved BAR addresses.* With ACPI, Linux assigns the BARs again at boot, which takes less than
  1 ms. A method of the host bridge (`_DSM`) could prevent this.
- *The real-time clock PL031 in the ACPI tables.* Linux binds its driver only through a device tree.
