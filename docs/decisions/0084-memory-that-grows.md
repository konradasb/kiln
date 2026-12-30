# 0084: Memory hotplug

**Context.** A guest that only occasionally needs a lot of memory should not hold it all the time. A
balloon does not solve this: the guest needs memory for the metadata of everything it could ever
use, and it gives back only what it chooses to. With virtio-mem, a device, the guest plugs and
unplugs blocks of memory. Firecracker and Cloud Hypervisor support it, and Linux has had the driver
since 5.8.

**Choice.**

- **`memory.size` is the total memory the guest should have,** and `memory.max` is the upper limit
  for it. `PATCH /v1/vms/{vm}` changes the size. The guest boots with the size in the spec at that
  time, and never has less. In Firecracker, the device size is separate from the machine's memory
  size, so a client has to add the two.
- **virtio-mem only, with no ACPI memory hotplug.** Cloud Hypervisor has both, and calls ACPI memory
  hotplug deprecated. ACPI adds whole memory modules, which a guest can rarely give back, and it
  serves guests without a virtio-mem driver. Windows has such a driver too, from the virtio-win
  project.
- **Boot memory stays for the life of the machine.** A rebooted guest has that much, and its driver
  gets the rest within a second. Otherwise, a reboot would have to move memory that is in the middle
  of a snapshot file.
- **The size is enforced.** The guest gets no block beyond the size it should have, and KVM does not
  know about unplugged blocks. A guest that accesses one reaches an address with no device behind
  it. Kiln's own devices refuse such addresses too, because the block map is part of the guest
  memory that all of them use. By default, Firecracker removes memory from KVM only in 128 MiB
  slots, and needs `mprotect` to keep its own devices out of the unplugged blocks within a slot.
- **Each block is a KVM memory slot,** and there are at most 512. A block is therefore 2 MiB for a
  `max` of up to 1 GiB, and 128 MiB for a `max` of 64 GiB. Every slot has to be registered with KVM
  when a VM is restored or forked, and the cost per slot grows with the number of slots (an Intel
  Pentium J5040 server, totals for all slots):

  | Slots | Add | Remove |
  |---|---|---|
  | 64 | 1.9 ms | 2.4 ms |
  | 256 | 6.9 ms | 11 ms |
  | 1024 | 32 ms | 70 ms |
  | 4096 | 205 ms | 620 ms |

  512 slots cost about 14 ms in a VM with all of its memory plugged. A VM that has not grown pays
  nothing.
- **A request gets all of its blocks or none.** If KVM or the host refuses one block, the others are
  rolled back.
- **The blocks have their own address range** above everything else. Its start and end are multiples
  of 2 GiB. The Linux driver uses only whole Linux memory blocks within the range, which are
  128 MiB, or 2 GiB in large guests. The range consumes address space, but no memory.
- **The range is not in the boot memory map.** The guest's virtio-mem driver discovers it, so a
  guest without the driver does not touch it.
- **A replugged block has undefined contents,** as far as Kiln's guarantees go. In practice, it
  contains zeros, or whatever the snapshot file holds at that position. An incremental snapshot
  therefore need not track that a block was unplugged.
- **Workers may register memory with KVM.** The worker that serves the device adds and removes
  slots, so its filter allows `KVM_SET_USER_MEMORY_REGION`. A worker compromised by a guest could
  map its own process memory into that guest, but the guest can then read and write that memory
  anyway.
- **A snapshot file covers the whole range,** with a hole wherever no block is plugged, and the
  snapshot state lists the plugged blocks. Reading and mapping such a file remains as simple as
  before. The state contains this list only for a VM with a `max`, so nothing changes for other VMs.
- **A `memory-resized` event reports that the guest has reached the requested size.** `PATCH`
  returns immediately, because a guest may take a long time, or never reach that size. With both
  other VMMs, a client has to poll. The event is sent at most once per request and once per reboot,
  after which the guest has to plug its memory again, so a guest cannot generate a flood of them.
- **Linux is told to keep unmovable allocations out of hotplugged memory,** with a default kernel
  argument, `memory_hotplug.online_policy=auto-movable`. In a test, a guest grew from 256 MiB to
  1 GiB, wrote a 600 MiB file, deleted it, and was asked to shrink back. With the argument, it was
  back at 256 MiB after 46 ms, in four runs out of four. Without it, the guest still held an extra
  28 to 40 MiB at the end of the 3 s wait. Linux applies this policy to hotplugged memory of up to
  three times the boot memory, because its own data must fit into the rest. A guest that grows
  beyond that may therefore retain some memory.

**What a guest gives back.** Linux migrates what it can out of a block, and keeps the block if it
cannot, for example if programs are using all of its memory. The `size` in a VM's document reports
how much memory the VM has.

**Limit of the boot memory (24 December 2026).** The pages that Linux migrates may fill the boot
memory, from which its kernel allocates its own data. A loop restored a guest with 256 MiB of boot
memory, let it grow, shrink and grow again, and did so in four VMs at once. With a file of 100 MiB
in memory, all of 397 rounds passed. With 212 MiB, 3 of 156 rounds failed: Linux had no memory for
the page structures of the new block. In other runs, with 208 MiB, the kernel panicked with `System
is deadlocked on memory` while 124 MiB of hotplugged memory were free. Kiln cannot see how a guest
uses its memory, so it does not refuse such a request. [memory.md](../memory.md#memory-hotplug)
warns of it.

**Open.** NUMA support for virtio-mem, once a guest can have NUMA nodes. vCPU hotplug is separate
work.
