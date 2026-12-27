# 0153: Processor caches of aarch64 guests

**Context.** Linux on aarch64 takes the sizes of the processor caches from the device tree, and
their types from the register `CLIDR_EL1`. Kiln described no caches
([0114](0114-aarch64-direct-boot.md)). A guest with three vCPUs on an Apple M4 (host Linux 6.18.53,
guest Linux 6.18.53) saw the default of KVM: an instruction cache and a unified second level that
all vCPUs share, both without a size.

- **Scheduling is not affected on such a host.** Without a description, Linux places all vCPUs in
  one scheduling domain.
- **The memory allocator depends on the sizes.** Linux frees large pages in bigger batches if the
  last level has enough space per CPU. Without a size, this optimisation is disabled.
- **Programs choose block sizes by them.** They read `/sys/devices/system/cpu`.

**Choice.**

- **The device tree describes the caches of CPU 0 of the host,** with their sizes, line sizes and
  numbers of sets. Firecracker and Cloud Hypervisor use the same source.
- **The ACPI table PPTT contains the same description.** A machine with hotplug uses ACPI tables
  ([0136](0136-acpi-on-aarch64.md)). The table has one processor package with all possible vCPUs,
  and one entry for all identical private caches.
- **The last level is shared by all vCPUs if several CPUs of the host share it.** All other levels
  are private. The topology on x86-64 follows the same rule.
- **Kiln writes the types into `CLIDR_EL1`.** Since Linux 6.3, KVM presents a simplified register,
  which lacks the data cache of the first level. Linux ignores the description of a cache that the
  register lacks. Firecracker 1.19.0 also writes the register, and Cloud Hypervisor 55.0 does not.
- **The fields for cache maintenance remain those of KVM.** Only the types change.
- **An incomplete description is ignored.** If the host kernel does not know a size, as in a Linux
  VM on a Mac, the guest sees the same caches as before.

**Tests.** `crates/kiln-vmm/tests/linux_guests/caches.rs` mounts the description of a simulated host
with three levels over that of the real host, and compares it with the caches in the guest, with a
device tree and with ACPI.

**Known limits.**

- The effect of the description on the throughput of a guest was not measured separately.
