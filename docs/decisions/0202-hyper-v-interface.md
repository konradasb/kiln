# 0202: Hyper-V interface

**Context.** Windows measures time with the interface of Microsoft's hypervisor, and uses it for
operations that are slow in a VM: busy waiting, TLB flushes, and interrupts between processors.
Without the interface, Windows reads slower clocks, and its watchdogs can end a guest that was
paused. KVM implements a large part of the interface (`arch/x86/kvm/hyperv.c`). A VMM has to declare
it in CPUID.

**Choice.**

1. **`cpu.hyper_v` in the spec,** which is `false` by default. The interface adds about 3,000 lines
   of the host kernel to the attack surface, and Linux guests do not need it.
2. **The guest can use only what CPUID declares.** Kiln enables `KVM_CAP_HYPERV_ENFORCE_CPUID` for
   each vCPU. Without this capability, KVM accepts all registers and hypercalls, including those of
   its debugger interface. Kiln does not declare the hypercalls that KVM forwards to the VMM.
3. **`AccessHypercallMsrs` and `AccessVpIndex` are declared,** as the specification requires. Cloud
   Hypervisor did not declare them at first. Windows then ignored the clock page, and each read of
   the time caused a VM exit (Cloud Hypervisor #8380).
4. **The leaves of KVM move from `0x40000000` to `0x40000100`,** where KVM and Linux also search. A
   Linux guest with the setting still uses `kvm-clock`.
5. **A crash of Windows is reported like a kernel panic.** Windows writes the cause of a bug check
   to registers of the interface. KVM reports this to Kiln, which treats it like a write to the
   pvpanic device ([0104](0104-guest-panic-reports.md)). The guest needs no driver for this.
6. **The CPUID leaves of a snapshot enable the interface again.** The snapshot format has no new
   field. The registers of the interface are part of the vCPU state. KVM lists only the first
   register of the synthetic interrupt controller and of the timers, so Kiln adds the others.
7. **A host without the interface is an error,** `KILN-E0103`. It requires Linux 5.14, built with
   `CONFIG_KVM_HYPERV`.

**Alternatives.**

- **Enable it for all guests with firmware.** Most of these guests are Linux cloud images, which
  would only have a larger attack surface.
- **Declare everything that KVM supports** (`KVM_GET_SUPPORTED_HV_CPUID`). The features of a guest
  would then depend on the kernel of the host, and a snapshot could require a newer kernel.

**Verified** on an Intel Pentium J5040 server with Linux 6.12: minimal guests enable the clock page,
configure the interrupt controller and the timers, report a crash, reset the machine, and find no
register that is not declared. The registers and the clock page are correct in a second VM. A Linux
guest with the setting uses the interface of KVM, and continues after a restore.

**Not verified: Windows.** No Windows guest has run yet, because its evaluation images require a
registration and the acceptance of a license. Windows is therefore still "planned" in the
[feature comparison](../FEATURES.md).
