# 0114: Direct boot with a device tree on aarch64

**Context.** Linux on aarch64 has a single format for direct boot, `Image`. It receives the address
of a device tree, which describes the hardware.

**Options for the description of the hardware.**

1. **A device tree** with all devices, like Firecracker.
2. **ACPI tables,** like on x86-64. Linux on aarch64 finds them only through the EFI system table,
   which firmware normally provides. Cloud Hypervisor writes an EFI system table without firmware,
   and refers to it in a small device tree.

**Choice.** Option 1. It needs neither EFI tables nor an ACPI variant for aarch64.

1. **RAM from 4 GiB.** The device addresses of Kiln on x86-64 are between 3 and 4 GiB: PCI
   configuration spaces, BARs and the VM identity. With RAM above them, both architectures use the
   same addresses. Virtio devices use 64-bit addresses, so no device needs RAM below 4 GiB.
2. **The device tree in the first 2 MiB of RAM, and the kernel directly after it.** The kernel must
   be at a multiple of 2 MiB. Linux uses the remaining memory of the first 2 MiB after the boot.
3. **The initramfs at the end of RAM,** as on x86-64, but within the 32 GiB window that Linux
   requires.
4. **A custom encoder for the device tree,** in the crate `kiln-device-tree`. The encoder has about
   150 lines. The alternative `vm-fdt` checks the nesting of nodes at run time, whereas a tree of
   values cannot have an incorrect nesting.
5. **Preserved BAR addresses** (`linux,pci-probe-only`). Linux otherwise assigns all BARs again.
6. **No address randomisation of the kernel.** The property `kaslr-seed` would enable it. An
   uncompressed kernel on x86-64 has none either.
7. **No decompression.** Kiln rejects a kernel in the format EFI zboot, and one that is compressed
   with gzip. The error names the format. [0191](0191-compressed-aarch64-kernels.md) replaces this
   point: Kiln decompresses both.

**Not included.** The device tree does not describe the caches, which
[0153](0153-processor-caches-of-aarch64-guests.md) adds. The driver for
`VMClock` supports device trees only since Linux 7.0. A guest with an older kernel detects a restore
only through `VMGenID`. The lab kernel contains the change.

**Tests.** `crates/kiln-boot/tests/linux/aarch64.rs` boots Linux 6.18.53 with two vCPUs on an Apple
M4, and checks its messages. The device tree compiler `dtc` reports no warnings for the tree.
