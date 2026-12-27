# 0012: Split irqchip

**Context.** KVM can emulate all of a PC's interrupt controllers (the full irqchip, which
Firecracker uses) or only the local APICs (the split irqchip, which Cloud Hypervisor uses). With a
split irqchip, Kiln must emulate the remaining controller, the I/O APIC. A split irqchip also has no
8259 PIC and no 8254 timer. A guest with a KVM clock and a local APIC timer has no use for either.

**Measured** on an Intel Pentium J5040 server with a guest that counts interrupts, with the vCPU and
the sender each pinned to their own CPU. Creation time is the median over 389 VMs. Interrupt latency
is measured over 5 rounds of 20,000 interrupts each, from signalling an eventfd to the end of the
interrupt handler.

| | Split | Full |
|---|---|---|
| Irqchip creation | 5 µs | 404 µs |
| MSI to a running guest | 1.00 µs | 1.01 µs |
| MSI to a halted guest | 1.55 µs | 1.55 µs |
| I/O APIC line to a running guest | Same as an MSI | 5.74 µs |

**Choice.** Split irqchip. It saves 0.4 ms on each VM start. A line of Kiln's I/O APIC is a route
from an eventfd to an MSI, so it is as fast as an MSI. KVM's in-kernel I/O APIC instead hands each
interrupt to a worker thread first. A split irqchip also reduces the host kernel attack surface
exposed to a guest.

**Cost.** Each guest read or write of an I/O APIC register causes two exits from KVM, at about 3 µs
each. The guest accesses these registers only at boot and when it moves an interrupt to another
vCPU.

**Masking.** An interrupt is masked by disconnecting its eventfd from KVM. A signal raised in the
meantime stays pending in the eventfd and is delivered when the eventfd is reconnected. Devices
therefore never check a mask, and the eventfds hold the MSI-X pending bits.
