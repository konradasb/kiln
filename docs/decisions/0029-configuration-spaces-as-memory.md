# 0029: PCI configuration spaces as read-only memory

**Context.** Linux makes some 600 configuration space accesses while it boots. Through the I/O ports
`0xcf8` and `0xcfc`, each access causes two VM exits, each costing about 5 µs on the lab host.
Firecracker's default guest has no PCI at all.

**Choice.**

- **A function's configuration space is mapped as read-only memory** (`KVM_MEM_READONLY`) at its
  ECAM address. Reads do not cause a VM exit. Writes do, and Kiln then refreshes the copy before the
  vCPU resumes.
- **A function with a live configuration space has no such copy.** This applies to virtio once the
  driver uses the `VIRTIO_PCI_CAP_PCI_CFG` window, through which BAR registers are read. The memory
  mapping is then removed permanently, and reads reach the device.
- **There are no configuration I/O ports.** Wherever the ports respond, Linux prefers them to ECAM
  for the first 256 bytes. The ACPI tables describe ECAM, and Linux needs nothing else.
- **The I/O APIC has 8 pins**, not 24. Only legacy PC devices use these pins, and Kiln has two such
  devices. Linux takes several accesses to set up each pin.
- **There is also an MP table**, a mechanism that predates ACPI. No kernel here needs it. Without
  one, however, Linux searches 64 KiB for it, 16 bytes at a time, which costs 4 ms on every boot.

**Proof.** After every write, a property test and the `registers` fuzz target compare the mapped
copy with the values that the function returns.

**Costs.** Each function takes a KVM memory slot and a page. A restored or forked VM therefore maps
a page only when its guest reads the space ([0108](0108-fork-latency.md)). A vCPU thread may call
`KVM_SET_USER_MEMORY_REGION`, so its seccomp filter must allow it. PC firmware expects the I/O
ports, so they exist only for guests that boot through firmware ([0201](0201-uefi-firmware.md)).
