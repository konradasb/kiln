# 0137: vCPU hotplug

**Context.** Kiln must add vCPUs to running VMs, and remove them. A guest needs a description of
the vCPUs that can appear, an event for each change, and a way to release a vCPU. KVM can create
vCPUs at any time on x86-64. On aarch64, it requires that all vCPUs exist before the interrupt
controller starts. The control thread of a VM is confined, and may not create threads unless the
spec requests hotplug of devices or forks.

**Options for the creation of the vCPUs.**

1. **On demand,** like Cloud Hypervisor. A spare vCPU costs nothing before its first use. This is
   impossible on aarch64. On x86-64, the control thread needs more system calls, and the time stamp
   counter of a late vCPU has to be synchronised.
2. **All possible vCPUs at boot,** each with its thread. The threads of vCPUs that the guest may not
   use wait.

**Choice.** Option 2.

1. **`cpu.max` in the spec** is the maximum number of vCPUs, and enables the feature. `cpu.count` is
   the requested number. A VM without `cpu.max` is unchanged. `lifecycle.hotplug` is not required,
   because the control thread needs no additional system calls.
2. **The VMM withholds spare vCPUs.** Their threads never enter KVM. A guest that ignores the ACPI
   tables and starts such a vCPU itself therefore gains nothing. A vCPU that becomes available
   discards earlier starts ([0201](0201-uefi-firmware.md)). Snapshots, restores and forks treat all
   vCPUs alike, and contain the set of usable ones.
3. **A register of one byte for each vCPU.** The new device `ProcessorController` has no selector,
   so an access consists of one instruction, and a snapshot cannot separate a selection from its
   use. The device ignores the release of a vCPU that the VMM has not requested. The first vCPU
   always stays.
4. **ACPI on both architectures.** The interrupt tables describe all possible vCPUs, and mark the
   spare ones as *online capable*. Each vCPU has a device in the namespace, whose status depends on
   its register. Linux on aarch64 supports vCPU hotplug only with ACPI, so a VM with `cpu.max` has
   the tables of decision 0136.
5. **The last vCPUs leave first.** A request contains only a number. The minimum is one vCPU,
   irrespective of the number at boot. A reboot completes all requests, because the tables for the
   next guest contain the new number.
6. **The guest agent brings vCPUs online.** Linux leaves an additional vCPU offline until a program
   writes to `/sys`. The agent receives the events of the kernel for this purpose. A guest without
   the agent can use a udev rule.

**Measured** on the Intel Pentium J5040 with a Linux 6.18 guest and 256 MiB of memory.

| | Median |
|---|---:|
| `kiln resize --cpus` returns | 2.4 ms |
| The guest has an additional vCPU | 11 ms |
| The additional vCPU is online | 48 ms |
| The guest has released a vCPU | 36 ms |
| Boot with 2 vCPUs, without `cpu.max` | 120.1 ms |
| Boot with 2 vCPUs, `cpu.max = 2` | 120.0 ms |
| Boot with 2 vCPUs, `cpu.max = 8` | 121.9 ms |
| Boot with 2 vCPUs, `cpu.max = 32` | 142.9 ms |

The first four rows are medians of 40 changes between 2 and 3 vCPUs, from the start of the command.
A script in the guest polled `/sys` and brought the vCPU online, instead of the agent.
The others are medians of 12 boots each, in alternating order. With `cpu.max = 66` instead of 2, a
VM uses 24 MiB to 31 MiB more memory of the host. This is 0.4 MiB to 0.5 MiB for each spare vCPU,
and includes the memory that the guest kernel reserves for a possible CPU.

**Consequences.**

- A spare vCPU costs boot time and memory, so `cpu.max` should not be larger than necessary.
- The snapshot format has an optional field for the registers of the vCPUs.
- The topology in the CPUID leaves contains all possible vCPUs.
- On aarch64, some versions of Linux try to start spare vCPUs at boot. KVM has to refuse this
  ([0197](0197-withheld-vcpus-on-aarch64.md)).

**Rejected.**

- *A separate minimum for the vCPUs present at boot.* Linux on aarch64 also releases a vCPU that was
  enabled at boot.
- *The register layout of QEMU and Cloud Hypervisor.* It selects a vCPU with one register and
  accesses it with others. The state between the two accesses has to be saved, and Cloud Hypervisor
  had bugs in this place (its pull requests 8611 and 9339).
- *An interrupt that both hotplug controllers share.* Both architectures have a free one.
