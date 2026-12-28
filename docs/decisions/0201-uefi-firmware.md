# 0201: UEFI firmware

**Context.** Kiln boots a kernel directly (*direct boot*), which needs the kernel, the initramfs and
the kernel arguments as separate inputs. Cloud images of distributions contain their own boot
loader, and select the kernel themselves. After an update of the guest, direct boot still starts the
old kernel. Other operating systems, such as Windows, start only through firmware.

Two builds of firmware exist for VMMs without an emulated PC chipset, both published by the project
Cloud Hypervisor: `CLOUDHV.fd` of EDK2, and the smaller `rust-hypervisor-firmware`. Kiln could load
the second one as a kernel, but the firmware found no disk, because Kiln has no PCI configuration
ports.

**Choice.**

1. **`boot.firmware` in the spec,** and `--firmware` on the command line. It replaces `boot.kernel`.
   A spec with firmware and a kernel, an initramfs or kernel arguments is invalid, because the boot
   loader in the guest determines all three.
2. **The entry point is that of PVH.** Both builds are ELF files with a PVH entry point, so the
   loader for `vmlinux` also places the firmware. EDK2 declares its 64-bit file as a program for
   i386, which Kiln accepts only for firmware.
3. **Hardware that only firmware needs exists only in VMs with firmware:**

   | Device | Reason |
   |---|---|
   | PCI configuration ports `0xcf8` to `0xcff` | both builds find PCI devices through these ports |
   | ACPI timer at port `0x608` | EDK2 measures time with it |
   | PCI ID `8086:0d57` of the host bridge | EDK2 recognises its platform by this ID |
   | 32-bit BARs instead of 64-bit BARs | EDK2 moves the BARs. It assigns 32-bit addresses within the PCI window of Kiln, and 64-bit addresses directly above the RAM. PCI devices of the host can have 64-bit BARs since [0252](0252-large-bars-with-uefi-firmware.md) |

   A VM with direct boot is unchanged. Linux would otherwise prefer the ports to ECAM, with two
   exits per access ([0029](0029-configuration-spaces-as-memory.md)).
4. **The snapshot contains the selected configuration register** as an optional field. The ACPI
   timer derives its value from the clock of the host. It starts from zero after a restore, which a
   reader sees as a normal overflow of the 24-bit counter.
5. **Kiln does not contain or distribute firmware.** The user downloads a build, as for a kernel.

**A defect in vCPU hotplug** became visible with firmware. EDK2 starts all other vCPUs at boot with
a broadcast (INIT and SIPI). KVM keeps these interrupts for a vCPU that the guest may not use yet.
When the host added this vCPU later, it executed code at the address from the broadcast. The guest
had used this memory for something else since then, and the VM ended with a triple fault.
`Vcpu::set_availability` now also has an effect on x86-64: a vCPU that becomes available discards
these interrupts, before the guest is notified ([0197](0197-withheld-vcpus-on-aarch64.md) has the
same order).

**Verified** on an Intel Pentium J5040 server:

- An unmodified cloud image of Debian 13 boots with `CLOUDHV.fd` through `shim` and GRUB. The
  network, hotplug of vCPUs, memory and disks, a snapshot, a restore, a reboot and a shutdown work.
- Automated tests start a small EFI program from a disk with both builds. The guest then reboots,
  and continues after a restore.

**Limits.**

- **The UEFI variables are not persistent.** `CLOUDHV.fd` keeps them in RAM. A change of the boot
  order survives a reboot of the guest, but not the end of the VM. Secure Boot is not available.
- **`rust-hypervisor-firmware` has no UEFI variables.** The `shim` of Debian 13 ends with an error
  for this reason. The firmware starts boot loaders without `shim`.
- **Only x86-64.** The build of EDK2 for aarch64 expects the memory layout of Cloud Hypervisor, with
  a device tree and flash memory at fixed addresses.

**Rejected.**

- *Firmware as the value of `boot.kernel`,* as in Cloud Hypervisor's `--kernel`. The hardware of the
  VM depends on this choice, and the file format alone does not reveal it.
- *The ports and the timer in every VM.* Each boot of Linux would be slower, and the attack surface
  larger, for a feature that most VMs do not use.
- *A window for 64-bit BARs above the RAM.* EDK2 determines its position from the RAM, and does not
  know the range for memory hotplug. The window below 4 GiB has space for all virtio devices. A VM
  without firmware has such a window for PCI devices of the host
  ([0203](0203-pci-passthrough.md)). [0252](0252-large-bars-with-uefi-firmware.md) adds one for VMs
  with firmware whose RAM is the last memory.
- *A build of EDK2 for Kiln.* It would have to be maintained and updated after each vulnerability.
  The existing build works without changes.
