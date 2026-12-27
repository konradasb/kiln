# 0112: Architecture-specific modules with common names

**Context.** Kiln gains support for aarch64. Until now, code for x86-64 was mixed with common code:
the trait `Vcpu` had 12 methods with `#[cfg(target_arch = "x86_64")]`, and the machine stored CPUID
leaves, a TSC frequency and I/O APIC lines. The architectures differ in the registers, the clocks,
the interrupt controller, the platform devices, the firmware tables and the boot protocol. They do
not differ in the lifecycle: start, pause, snapshot, restore, fork and reboot.

**Options.**

1. **A type parameter** for the architecture on `Machine`, `Board`, `Vcpu` and all their users.
2. **Associated types** in the hypervisor traits. The traits could then no longer be used as trait
   objects without naming every associated type.
3. **A module per architecture** that defines the same names. A single `cfg` per crate selects the
   module.

**Choice.** Option 3. A binary runs on one architecture only, so a choice at compile time is
sufficient.

- Each crate with architecture-specific code has a module `x86_64` and a module `aarch64`. Both
  define the types and functions that the common code uses, with the same names.
- In `kiln-hypervisor`, `Hypervisor`, `Vm` and `Vcpu` each inherit from one trait of the module:
  `HostFeatures`, `VmArchitecture` and `VcpuRegisters`. Common code uses only one of their methods:
  `VmArchitecture::clock`, which every architecture defines.
- `VcpuState`, `ClockReading` and `VcpuClock` exist on both architectures with different fields.
  Common code passes them on without access to their fields.
- In `kiln-vmm`, the module `machine::architecture` contains the platform devices, the firmware
  tables, the processors and the clocks of a machine.
- `#[cfg(target_arch = …)]` occurs only where a module is selected or exported, not within
  functions.

**Consequences.**

- A missing definition is a compile error on the other architecture.
- A crate without a module for aarch64 compiles only for x86-64, like the crates that depend on it.
  `kiln-hypervisor` has both modules (0113).
- The snapshot format of x86-64 does not change. A snapshot of one architecture cannot be read on
  the other.
- Firecracker 1.19.0 and Cloud Hypervisor 55.0 also have a module per architecture, but their common
  code has conditions too. `builder.rs` and `device_manager/` of Firecracker have 101 lines with
  `cfg(target_arch`. `vm.rs`, `cpu.rs` and `device_manager.rs` of Cloud Hypervisor have 204.
