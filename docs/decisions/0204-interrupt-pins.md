# 0204: Interrupt pins of passed-through functions

**Context.** A PCI function can interrupt over a pin (INTx) instead of a message. Old devices and
some drivers have only this kind of interrupt, and a kernel with `pci=nomsi` uses no other. The
interrupt is level-triggered, and several functions can share a line. The host kernel masks it
whenever it signals the event, so somebody must remove the mask after the guest has handled the
interrupt. With the complete interrupt controller of KVM, an irqfd with a *resample* event does this.
KVM refuses such an irqfd with a split irqchip, which Kiln uses
([0012](0012-split-irqchip.md)).

**Choice.**

1. **Each function keeps its own event and its own interrupt line of KVM.** The message of this line
   comes from the entry of the I/O APIC. The interrupt therefore reaches the guest without Kiln.
2. **KVM reports the end of the interrupt to Kiln.** KVM does this for a level-triggered vector if
   one of the lines that are reserved for the I/O APIC has a route with this vector. Kiln sets such a
   route for each pin, and connects no event to it.
3. **Kiln then unmasks all functions of the pin.** A function whose cause persists signals its event
   again.
4. **The host enables the pin only when the guest unmasks the line**, and disables it while the guest
   uses MSI-X or MSI. VFIO permits only one kind at a time, and most drivers use messages.
5. **Only a VM with a device of the host has pins for PCI.** Its I/O APIC has 24 pins, and the ACPI
   namespace has a routing table. All other VMs keep 8 pins, because Linux programs each pin at boot
   ([0029](0029-configuration-spaces-as-memory.md)).
6. **x86-64 only.** On aarch64, the function has no pin for the guest. Devices of Arm servers use
   messages.

**Alternatives.**

- **An event for each signal through Kiln.** A thread would forward each interrupt, which adds its
  wakeup to the latency.
- **The complete interrupt controller of KVM.** This would change the interrupts of all VMs for a
  rare kind of device.

**Consequences.**

- Each interrupt causes one VM exit to Kiln, for the end of the interrupt.
- The register `Remote IRR` of the I/O APIC always reads as zero. Linux reads it
  before it moves an interrupt to another vCPU and before it clears a line. If a write ends the
  level-triggered vector of a line, Kiln unmasks its devices, because no later end of an interrupt
  belongs to the line.

**Verified** on an Intel Pentium J5040 server with Linux 6.12 and a Realtek RTL8125 network card. A
driver of Linux 7.3 (`uio_pci_generic`) received 200 of 200 timer interrupts of the card in each of
three runs, with no additional one. The driver `r8169` uses the pin with `pci=nomsi`, also after a
reboot of the guest.
