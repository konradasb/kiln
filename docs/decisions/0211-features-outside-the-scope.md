# 0211: Features outside the scope

**Context.** The [feature comparison](../FEATURES.md) listed ten features with the state "cut
proposed". Each has users in other projects, or was requested there. None has code in Kiln.

**Choice.** Kiln will not have these nine features:

| Feature | Benefit | Reason |
|---|---|---|
| TDX | The host cannot read the memory of the guest | Snapshots and forks read this memory. SEV-SNP remains possible on request |
| Nitro as the hypervisor | Isolation by the hypervisor of AWS instead of KVM | Such a VM cannot be paused, so it has no snapshots and no forks |
| MSHV as the hypervisor | Hosts with Microsoft Hypervisor | A second hypervisor interface for few users |
| riscv64 | Hosts with RISC-V processors | Few servers have such a processor |
| vDPA | Network cards with virtio queues in hardware | Few users have such a card. [PCI passthrough](../pci-passthrough.md) gives a guest such hardware directly |
| vfio-user | PCI devices in another process | [vhost-user](../vhost-user.md) serves the same purpose |
| virtio-scsi | Many disks behind one PCI function | MicroVMs rarely have so many disks |
| Merging of equal pages (KSM) | More VMs on a host | It leaks information between guests. Clones share memory without it |
| Live migration over RDMA | Faster migration of large guests | It needs special network cards on both hosts |

VMs that continue across an update of the host kernel remain possible on request. Linux only gained
the necessary interfaces recently, and neither Firecracker nor Cloud Hypervisor supports it.

**Consequences.**

- The feature comparison shows these features as "not planned".
- A concrete need can change this decision.
