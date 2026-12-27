# 0197: Withheld vCPUs on aarch64

**Context.** A VM with `cpu.max` has spare vCPUs, whose threads never enter KVM
([0137](0137-vcpu-hotplug.md)). On aarch64, guests with Linux 6.12 waited about 6 s for each spare
vCPU at boot, and could not use it later. Debian 13 refused to bring it online, and Amazon Linux 2023
crashed.

**Cause.** The interrupt table (MADT) of ACPI marks spare vCPUs as *online capable*, but not as
*enabled*. Linux has supported this since version 6.11, but its function `smp_prepare_cpus` marked
them as present nevertheless. Linux then starts all present CPUs with the PSCI call `CPU_ON`, and
expects an error from the firmware for those that it may not use.

KVM implements PSCI. A spare vCPU was powered off, so KVM powered it on and reported success. Linux
waited about 6 s for this vCPU, and then considered it stuck. When Kiln added the vCPU later, its
thread entered KVM, and the vCPU ran from the entry point of the failed start. Linux did not expect
it at this time. KVM answered `ALREADY_ON` to the next start.

Linux commit `f9a82544c717` marks only enabled CPUs as present. It is part of Linux 6.18.40, 7.1.5
and 7.2. Linux 6.12.122 does not contain it. Its message names only a problem with SMT as the
reason, which Linux 6.12 does not have.

**Options.**

1. **`CPU_ON` in Kiln.** The SMCCC filter of KVM (Linux 6.4 and later) can forward this call to the
   VMM. Patches proposed for QEMU use this approach. Kiln would have to implement `CPU_ON`
   completely, including the reset of another vCPU, and each start of a vCPU would cause an exit.
   Hosts with older kernels would need a second solution.
2. **Another run state for spare vCPUs.** KVM refuses `CPU_ON` for a vCPU that is not powered off.
3. **No mark in the MADT.** Linux ignores such an entry permanently, so the vCPU could never be
   added.

**Choice.** Option 2.

- **A withheld vCPU counts as powered on.** Kiln sets its run state in KVM to
  `KVM_MP_STATE_RUNNABLE` before the guest runs. `CPU_ON` then returns `ALREADY_ON` immediately,
  and changes nothing. The thread of the vCPU still never enters KVM.
- **An additional vCPU is powered off first.** Kiln changes the run state before it notifies the
  guest, because the guest may start the vCPU at once.
- **A vCPU that the guest has released** is withheld again, after its thread has left KVM.
- **A snapshot contains a withheld vCPU as powered off,** as before. The format is unchanged, and
  earlier versions of Kiln can restore the snapshot. Snapshots of earlier versions also benefit from
  the correction, except if the guest has already given up its spare vCPUs.
- **Only VMs with spare vCPUs change.** Each spare vCPU costs one request to its thread and one
  `ioctl` when the VM starts. The seccomp filter already allowed `KVM_SET_MP_STATE`.
- **x86-64 is unchanged.** A guest starts a vCPU with interrupts, which have no response.

**Measured** on an Apple M4 in a Linux VM, so the guest was nested. The guest was Amazon Linux 2023
with Linux 6.12.120, 2 vCPUs and `cpu.max = 4`. The time is from the kernel log, one boot each.

| | Before | Now |
|---|---:|---:|
| Linux has started its vCPUs | 11.3 s | 0.05 s |

**Consequences.**

- All kernels with hotplug of vCPUs work, which are Linux 6.11 and later with
  `CONFIG_ACPI_HOTPLUG_CPU`. The aarch64 kernel of Amazon Linux 2023 does not have this option. It no
  longer crashes, but a program in the guest has to bring an additional vCPU online without an event,
  and the guest cannot release a vCPU.
- Linux without the commit above prints two errors for each spare vCPU at boot, such as `psci:
  failed to boot CPU2 (-22)`. They have no effect. The error `DENIED` would avoid them, but KVM never
  returns it.
- `AFFINITY_INFO` reports a withheld vCPU as powered on. Linux calls this function only for a vCPU
  that it has just stopped, before the release.
- The host needs no additional feature. KVM on aarch64 has supported this run state since Linux 4.1.
