# 0246: Hotplug of pmem devices

**Context.** Clients can add disks, network cards, shared directories and PCI devices of the host to
a running VM with `lifecycle.hotplug` ([0135](0135-pci-hotplug.md)), but no
[pmem devices](0140-virtio-pmem.md). The image of a pmem device is guest memory, so its addition and
removal also change the guest memory. Until now, all images were mapped at the start and unmapped at
the end of the VM.

Many components can access the image: the vCPUs, the host kernel with
[vhost-net](0132-vhost-net-as-an-option.md), and each device of Kiln whose request has a buffer
in a DAX file. None of them may access the addresses after the VM process has unmapped the image,
because the process could reuse the addresses for other memory. Cloud Hypervisor had a bug of this
kind at shutdown (GHSA-3r3x-6hgg-2m38).

**Choice.** The mapping of an image has several owners, and the last one unmaps it. The type
`AttachedFile` in `kiln-memory` is a counted reference to the mapping. These are the owners:

| Owner | Releases the image |
|---|---|
| the list of attached files in `GuestMemory` | when the guest has released the device |
| the hypervisor, for the KVM memory slot | after KVM has removed the slot |
| each vhost-net connection, for its memory table | after the kernel has accepted a table without the image |
| each list of buffers of a device | after the transfer |

No component therefore has to wait for the others, and the removal does not have to know all
transfers in progress. A disk request with `io_uring` that began before the removal completes, and
the image stays mapped and locked until then.

*Addition*

1. The client opens the image, and sends it with the request `AddPmem`.
2. The VM process locks the image and checks its size, as at the start of a VM.
3. The VM process maps the image at the first free address behind the other memory.
4. The VM process adds the KVM memory slot, and replaces the memory tables of vhost-net.
5. The VM process creates the device, pauses the vCPUs, and connects the device to a PCI slot.

The guest runs during the first four steps, because KVM waits for a grace period of the host kernel
when it changes a slot. A failed step undoes the previous ones.

*Removal*

1. The guest releases the device, and writes its slot to the eject register.
2. The VM process pauses the vCPUs, removes the device and its worker thread, and removes the image
   from the list. Devices then refuse its addresses.
3. After the pause, the VM process replaces the memory tables of vhost-net and removes the KVM
   memory slot.

If the kernel refuses a change in step 3, the VM process logs an error and keeps the mapping until
its end.

*Addresses*

- **Each image starts at the first multiple of 1 GiB with enough free space.** Before, the images
  followed each other in the order of the spec. After a removal, their addresses can have gaps.
- **Snapshots and migrations contain the addresses** (`MachineState.pmem`). The driver in the guest
  has read the address at its start and does not read it again. Kiln checks the addresses at a
  restore like all other values of a snapshot. A snapshot without this field has the previous
  addresses.
- **Kiln refuses an image that the guest cannot address** ([KILN-E0430](../errors.md#kiln-e0430)).
  The confined process cannot ask KVM for the limit, so Kiln stores the limit at the start of the
  VM.

*Snapshots, forks and confinement*

- **Kiln refuses changes of the devices during a snapshot and a migration,** as for other devices.
  A snapshot therefore always contains the same images as the spec.
- **A child inherits the mappings of its parent.** A forkable VM can only add read-only images, like
  at its start.
- **The VM process needs no additional system call.** The filter of a VM with hotplug already allows
  `mmap` without `PROT_EXEC`, `munmap`, `flock`, `KVM_SET_USER_MEMORY_REGION` and
  `VHOST_SET_MEM_TABLE`, for new disks, memory hotplug and new network cards.
- **A jailed VM needs no access to the path of the image,** except after a restart.

**Limits.**

- *A forked child keeps an inherited image mapped and locked until its end, even after a removal.*
  The child cannot release the KVM memory slots of its parent, which are an owner. The guest of the
  child cannot access the image any more, and the image is read-only.
- *A network card can keep a removed image mapped* while the guest has given it receive buffers in
  the image. Each frame that arrives releases a buffer.
- *PCI devices of the host cannot access an image.* This applies to all pmem devices.
- *A pmem device cannot be added over a network,* because the client passes an open file.

**Rejected.**

- *A removal that waits for all transfers in progress.* The control thread would have to stop every
  queue of every device. A disk on slow storage would delay the removal, and the other requests to
  the VM.
- *One reserved address range for all images, as for memory hotplug.* The spec would need a maximum
  size, and the range would shorten the addresses for the memory of PCI devices in every VM with
  hotplug.
- *The original addresses after a restore from the order in the spec.* An image after a gap would
  move, and the guest would access other addresses.
- *Images that stay mapped until the end of the VM.* The simplest protection, but the lock of a
  writable image would remain too, so no other VM could use the image. A VM with many changes would
  also use up its addresses.
