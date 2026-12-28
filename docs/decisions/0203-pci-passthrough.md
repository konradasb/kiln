# 0203: PCI passthrough

**Context.** Some guests need hardware: NVMe disks, network cards with functions of their own, and
GPUs. Linux provides such devices to a process with VFIO. It has two interfaces: containers with
IOMMU groups, and since Linux 6.6 a file for each device together with iommufd. Firecracker has
passthrough as a developer preview, with containers only. Cloud Hypervisor supports both interfaces.

**Choice.**

1. **`host_devices` in the spec, with the PCI address of each device.** An address is what
   administrators know from `lspci`. Kiln finds the files of VFIO itself.
2. **iommufd first, and containers if the kernel has no iommufd.** The distribution kernels of 2024
   and earlier often lack iommufd.
3. **The guest accesses the registers directly,** except for the pages with the MSI-X table. A VM
   exit for each access would cost more than the device saves.
4. **Kiln provides some registers of the configuration space itself:** the BARs, the control of the
   interrupts and the power state. All others are those of the device. `vfio-pci` in the host kernel
   refuses changes that affect the host. Kiln hides capabilities that the guest cannot use, and
   those with invalid links.
5. **A device never reaches memory that has been withdrawn from the guest.** At a reboot, Kiln
   returns the memory of the guest to the host. The devices are stopped, reset, and separated from
   this memory first. They get access to the memory of the next guest when it starts.
6. **The guest cannot stop its VM through the device.** A guest that disables the memory decoding of
   a device, or puts it to sleep, would cause a bus error at the next access. Kiln removes the
   mapping before it forwards the first change, and does not forward the second.
7. **Functions that contradict DMA are refused in the spec:** the balloon, forks and the tracking of
   changes. virtio-mem works: a block is mapped for the devices when it is plugged, and unmapped
   before it is unplugged.
8. **Devices can access the registers of each other** if the VM has several. A container maps the
   registers through the address in the process, and an iommufd through a DMA buffer, which Linux
   6.19 introduced. A refusal is not an error, because most devices never use this access. A VM with
   one device does not have these mappings.
9. **A jail names its devices with `kiln jail --host-device`.** The jailed process then opens the
   files itself, as it does outside a jail. The jail contains the device nodes and the sysfs links
   of these devices only. Files that the client passes would also work, but each SDK would then need
   the search in sysfs, and both interfaces of VFIO.
10. **A device can be added to a running VM and removed from it,** with the hotplug slots of
    [decision 0135](0135-pci-hotplug.md). The client opens the files and passes them with the
    request, because the process of the VM can open none. The kernel pins the guest memory before
    the pause of the vCPUs, so the pause does not depend on the size of the memory. A VM without a
    device from its start has no interrupt lines for pins, because Linux spends time on each line at
    boot. Such a VM accepts a device only with MSI or MSI-X.
11. **64-bit BARs are above the RAM,** in a window that the firmware tables declare. A BAR of a GPU
    can have 128 GiB, and its address is a multiple of its size. The window is the largest one that
    fits between the end of the memory, including the range for memory hotplug, and the end of the
    physical addresses: 256 GiB with 39 address bits, and at most 4 TiB. Only VMs with a device of
    the host or with hotplug have the window. Snapshots contain its position, because it depends on
    the processor, and the guest knows it from its first boot. The window of a VM with firmware has
    another position and more conditions ([0252](0252-large-bars-with-uefi-firmware.md)).
12. **No dependency on the `vfio-ioctls` crates.** Kiln needs 20 requests. The crates would add a
    second model for guest memory and for the hypervisor.

**Alternatives.**

- **A path in sysfs,** as in Cloud Hypervisor. It is longer, and has the same information.
- **Mapping the guest memory on demand.** This requires a virtual IOMMU in the guest, or devices
  with page requests. Few devices have these.
- **MSI with several messages.** Linux drivers use MSI-X for several interrupts, so one message is
  sufficient.

**Verified** in two configurations. A fuzz target also gives a guest devices with arbitrary
configuration spaces and BARs.

- **A network card over a container:** Realtek RTL8125 on an Intel Pentium J5040 server with
  Linux 6.12.
  - Linux 7.3 in the guest loads its driver, which finds the MAC address and operates the PHY. Five
    timer interrupts of the card reach the guest, and the card writes its counters to the guest
    memory. The host kernel reports no fault of the IOMMU.
  - The device works again after a reboot of the guest. Memory hotplug works, and a snapshot is
    refused. A jailed VM without privileges uses the card as well.
  - A running VM with 256 MiB of memory receives the card and releases it three times in a row. The
    BARs of the card are at 256 GiB in the guest.
- **Two NVMe disks over iommufd and over a container:** EBS volumes of the AWS hosts m7i.metal-24xl
  (Intel) and c8a.metal-24xl (AMD) with Linux 7.3.
  - The NVMe driver of Linux writes 32 MiB to each disk and reads the same content back. Each queue
    has its own interrupt.
  - Each disk writes the registers of the other one to its medium. The guest reads them back, and
    they are equal to the registers that the processor reads. Both directions work, with both
    interfaces.
  - A reboot, memory hotplug, hotplug of the device and a jailed VM work over iommufd as well. A
    second VM cannot take a device that is in use.

**Not verified yet:** GPUs, virtual functions, aarch64 hosts, and network traffic, because the card
has no cable.
