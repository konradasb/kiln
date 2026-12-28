# 0252: Large BARs with UEFI firmware

**Context.** A VM with direct boot has a window for 64-bit BARs above the RAM
([0203](0203-pci-passthrough.md)). A VM with firmware had none ([0201](0201-uefi-firmware.md)), so
all PCI devices of the host shared the 480 MiB below 4 GiB. A GPU with a BAR of several GiB does not
fit there. Guests that boot only through firmware, such as Windows, could not use it.

**Behaviour of the firmware,** from the sources of the two builds that Kiln supports:

| | EDK2 (`ch-97eeb7b09`) | `rust-hypervisor-firmware` 0.5.0 |
|---|---|---|
| Window in the ACPI tables | passes the tables on, and does not read the window | passes the tables on, and does not read them |
| BARs that the VMM has assigned | ignores them, and assigns all BARs again | keeps them, and assigns only BARs with the address 0 |
| Range for 64-bit BARs | from the end of the RAM, but at least 4 GiB, to the end of the physical addresses | none |
| Physical address size | from CPUID, but at most 46 bits, or 48 bits with 5-level paging. At most 40 bits if the processor has no pages of 1 GiB | not used |
| Order | the lowest address that is a multiple of the largest BAR, then by descending size | |
| Accessible addresses | the whole range | the first 4 GiB |

EDK2 determines the end of the RAM from the RAM entries of the PVH memory map. It does not know the
range for memory hotplug, or the images of pmem devices.

**Choice.**

1. **The window of a VM with firmware starts at the end of the RAM,** but at least at 4 GiB. It ends
   at the end of the physical addresses, and has at most 4 TiB. EDK2 then assigns addresses within
   the window that the tables declare. Cloud Hypervisor has the same layout.
2. **Only a VM whose RAM is the last memory has the window.** A VM with `memory.max`, a pmem device
   or `lifecycle.hotplug` has other memory behind the RAM, or can get it later. EDK2 would assign
   the same addresses to BARs. All BARs of such a VM have 32 bits, as before.
3. **Only devices of the host get 64-bit BARs.** The BARs of virtio devices still have 32 bits,
   because `rust-hypervisor-firmware` accesses the disks and maps only the first 4 GiB.
4. **A VM without a device of the host is unchanged,** and so are VMs with direct boot. Snapshots
   are not affected, because a VM with such a device has none.

**Limits.**

- EDK2 can leave a BAR without an address if the BARs almost fill the physical addresses. An example
  is three BARs of 128 GiB with 39 address bits.
- Windows and GPUs have not been tested.

**Rejected.**

- *The window of direct boot.* Its start is a multiple of its size, for example 256 GiB. EDK2 would
  assign addresses between the RAM and the window, which the operating system finds outside all
  windows.
- *The range for memory hotplug behind the window.* EDK2 uses the addresses up to the end that CPUID
  reports, so no address behind the window is safe.
- *A reserved entry in the memory map for the range of memory hotplug.* EDK2 ignores reserved
  entries when it determines the end of the RAM.
- *64-bit BARs for virtio devices.* Their BARs are small, and the space below 4 GiB is sufficient.

**Verified** in a Linux VM of QEMU without hardware virtualization, which emulates AMD-V, an IOMMU
and an NVMe disk with a 64-bit BAR of 16 KiB. An EFI program reads the BARs after each of the two
builds has started it. The BAR of the disk is at 4 GiB, the first address of the window, and those
of the virtio devices are below 4 GiB. No operating system has used the window with firmware yet.
