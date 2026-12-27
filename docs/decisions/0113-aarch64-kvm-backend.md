# 0113: GICv3 with ITS and KVM register list on aarch64

**Context.** The KVM backend for aarch64 differs from that for x86-64 in four points:

- KVM emulates the complete interrupt controller, a GIC. There is no split variant.
- KVM accesses registers one at a time, and lists the registers that a vCPU has.
- The guest starts vCPUs, resets the machine and powers it off through PSCI, a firmware interface
  that KVM implements.
- The counters have one offset for the VM instead of one for each vCPU.

**Choice.**

1. **Only a GICv3 with an interrupt translation service (ITS).** Kiln refuses a host with a GICv2
   (`KILN-E0103`). A GICv2 supports at most 8 vCPUs, and message-signalled interrupts only through
   an extension that KVM does not emulate. Every Kiln device uses MSI-X.
2. **32 shared peripheral interrupts.** Interrupt lines 0 to 31 of the hypervisor belong to them.
   They are for the few platform devices. PCI devices use the ITS, with the PCI requester ID as the
   device ID.
3. **Start of the interrupt controller after the last vCPU.** KVM creates no vCPU after the start of
   the GIC, and connects no `irqfd` before it. The caller therefore creates all vCPUs, then calls
   `VmArchitecture::start_interrupt_controller`, and then connects the interrupts.
4. **The register list of KVM as the state of a vCPU.** `VcpuState` contains the ID and the value of
   each register in the order of KVM. Kiln needs no table of registers, and new registers of a
   kernel are part of a snapshot without a change in Kiln.
5. **Counters separate from the registers.** `VcpuClock` contains the virtual and the physical
   counter. A write to a counter of one vCPU sets the offset for all vCPUs. The physical counter has
   an offset from Linux 6.4.
6. **Guest addresses of at most 40 bits**, or fewer if the host supports fewer. The address space of
   a guest is therefore 1 TiB.
7. **Pointer authentication for the guest** if the host supports it.

**Not included.** [0162](0162-sve-in-aarch64-guests.md) adds the scalable vector extension (SVE).
The state of the interrupt controller follows with snapshots.

**Tests.** `crates/kiln-hypervisor/tests/aarch64_guests` runs minimal guests on KVM, on an Apple M4
with nested virtualization. They cover device accesses, doorbells, PSCI, shared interrupts, an
interrupt through the ITS, dirty tracking, and the restore of a vCPU in another VM.
