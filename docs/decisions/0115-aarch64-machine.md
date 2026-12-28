# 0115: Platform devices and processors of the aarch64 machine

**Context.** Guests on aarch64 expect a serial port, a clock, a way to shut down, and a report of
kernel panics. The x86-64 machine provides them through I/O ports and ACPI, which do not exist in a
device tree machine.

**Choice.**

1. **One device for each purpose, at fixed addresses below the PCI bus:**

   | Purpose | x86-64 | aarch64 |
   |---|---|---|
   | Serial console | 16550A at port 0x3f8 | 16550A at 0x0900_0000 |
   | Real-time clock | MC146818 | PL031 |
   | Shutdown request | ACPI power button | GPIO key on a PL061 |
   | Report of a panic | pvpanic port | pvpanic in memory |
   | Power-off, reset | ACPI registers, i8042 | PSCI, which KVM implements |

   Firecracker and Cloud Hypervisor also use the PL031 and the PL061. The 16550A is the device of
   the x86-64 machine, so the console has one implementation, and `console=ttyS0` works on both
   architectures. Cloud Hypervisor has a PL011 instead, whose console is `ttyAMA0`.
2. **The interrupt controller is part of the board state.** On x86-64, the state of the local APICs
   belongs to the vCPUs. The registers of the GIC are attributes of the VM. The board saves them
   after all devices, and restores them after the vCPUs.
3. **A PSCI reset is a reboot, not a crash.** KVM reports both a PSCI reset and an x86-64 triple
   fault as a stopped vCPU. `VcpuStop::Reset` and `VcpuStop::TripleFault` distinguish them.
4. **All features of the host processor.** CPU profiles and performance counters
   are not supported yet. A spec that requires them is refused.
5. **A new random seed for each boot,** including after a reboot. Linux receives it in the device
   tree.

**Tests.** `cargo xtask test --on mac` runs the tests of all crates in a VM on an Apple M4,
including those that boot Linux with disks, networks, vsock, shares and memory hotplug.
