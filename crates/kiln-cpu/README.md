# kiln-cpu

Features and feature registers of vCPUs: CPUID and MSRs on x86-64, and `ID_AA64*_EL1` on aarch64.

**Used by** `kiln-vmm`, `kiln-command-line` · **Linux and macOS** · **No `unsafe`**

## The problem

A guest identifies its processor with the instruction `cpuid`, and the VMM defines the result. The
simplest VMM would pass on what KVM reports for the host. The guest would then see a processor that
does not match the VM:

- 128 cores in a VM with two vCPUs, and caches that are shared among them;
- performance counters that work, but can delay the boot of Linux by 17 ms;
- virtualization instructions, which open a large part of KVM to an untrusted guest;
- instructions whose registers KVM does not enable for this process.

This crate turns the capabilities of the host into the description of a consistent guest processor.
It also decides whether a saved guest can continue on a different host.

On aarch64, KVM creates a consistent description. This crate can only limit it to a CPU profile, and
compare it with that of a saved guest.

## Background: CPUID and MSRs

**CPUID** is a table. A program puts a function number, and sometimes an index, into two registers,
and receives four registers (EAX, EBX, ECX, EDX). One entry of the table is called a *leaf*. Leaf 1,
for example, contains the most important feature bits. In a guest, KVM answers from a table that the
VMM provides for each vCPU.

**MSRs** (model-specific registers) are configuration registers of the processor. The firmware of a
PC initialises some of them before the kernel starts. Kiln boots without firmware, so the VMM has to
do this.

**Feature registers** are the equivalent of CPUID on aarch64. Each register `ID_AA64*_EL1` has 16
fields of 4 bits, and a field contains the version of an extension. KVM returns its own values when
the guest reads such a register. Since Linux 6.7, a VMM can lower them before the first vCPU runs.

**The topology** tells the kernel which vCPUs share a core or a cache. The scheduler of the guest
uses it.

## How it works on x86-64

```mermaid
flowchart LR
    kvm["leaves that KVM supports"] --> profile["CPU profile<br>(optional)"]
    profile --> features["features"]
    features --> topology["topology"]
    topology --> vcpu["leaves of one vCPU"]
    registers["MSRs"] --> vcpu
```

1. **Profile.** `HostProcessor::limited_to` restricts the features to a CPU profile, so that the
   guest can move between different hosts ([`kiln-cpu-profile`](../kiln-cpu-profile/README.md)).
2. **Features.** Kiln changes only a few of them:

   | Change | Reason |
   |---|---|
   | add: hypervisor present, TSC deadline timer | KVM leaves them to the VMM |
   | add: frequencies of the TSC and the APIC timer | the guest does not have to measure them |
   | hide: performance counters | up to 17 ms of boot time; can be enabled in the spec |
   | hide: virtualization instructions | attack surface of the host kernel; can be enabled in the spec |
   | hide: shadow stacks | a snapshot would not contain all of their state |
   | hide: AMX | KVM does not enable its registers for Kiln |
   | hide on AMD: `IA32_ARCH_CAPABILITIES` | no AMD processor has this register |

3. **Topology.** The guest has one package, and each vCPU is a core with one thread. L1 and L2
   caches are private, and the L3 cache is shared.
4. **MSRs.** Kiln enables fast string instructions, without which Linux copies memory more slowly,
   and sets the default memory type to write-back. A new vCPU also has the microcode revision of the
   host. With KVM's default value, Linux assumes the errata of the first microcode: on AMD Zen 5, it
   disables `RDSEED` ([decision
   0169](../../docs/decisions/0169-fewer-exits-during-a-linux-boot.md)).

**Restore on a different host.** KVM accepts a description with features that the host lacks. The
guest would then fail at some later time with an invalid opcode. `check` compares the processor of
the guest with the host before the restore, and requires:

- the same vendor;
- all features that the guest may use;
- no vulnerability for which the guest has not enabled a mitigation;
- physical addresses that are at least as long.

[`kiln-cpu-profile`](../kiln-cpu-profile/README.md) decodes the leaves of the guest, also for
`kiln snapshot inspect`, which runs on hosts of any architecture.

## How it works on aarch64

1. **`HostProcessor`** reads the feature registers of a new vCPU, and the mask of the
   bits that KVM lets the VMM change.
2. **`limited_to`** computes the registers for a profile. A feature that KVM cannot hide is an
   error.
3. **`apply`** writes the changed registers to one vCPU. All vCPUs of a VM share them.
4. **`ProcessorFeatures::check`** compares the registers of a saved guest with the host before a
   restore. It requires the same processor model, all features of the guest, and physical addresses
   that are at least as long. KVM makes the same comparison, but its error does not name the
   feature.

## How it fails

- **The host does not support the profile.** The error lists the missing features, and the VM is not
  created.
- **A saved guest does not fit the host.** The restore fails with KILN-E0501, which lists the
  differences. The snapshot stays valid for other hosts.
- **KVM rejects a register.** For registers that are optional or unknown to older kernels, Kiln
  continues. For all others, the VM is not created.

## Compared with Firecracker and Cloud Hypervisor

This table describes Firecracker 1.19.0 and Cloud Hypervisor 55.0.

| | Kiln | Firecracker | Cloud Hypervisor |
|---|---|---|---|
| Threads per core | 1 | 1 or 2 | configurable |
| Performance counters | hidden, optional | hidden | as reported by KVM |
| Virtualization instructions | hidden, optional | not supported | hidden, optional; also on aarch64 |
| TSC frequency in CPUID | yes | no | yes |
| Check of the features before a restore | yes | no, left to the user | yes, x86-64 with KVM |
| Restriction to common features | profiles by name | templates of register bits | experimental, x86-64 only |

## Code map

In `src/aarch64/`:

| File | Contents |
|---|---|
| `aarch64.rs` | `HostProcessor` for profiles, and `ProcessorFeatures` for the comparison before a restore |
| `errors.rs` | the differences between a profile or a guest and the host |

In `src/x86_64/`:

| File | Contents |
|---|---|
| `x86_64.rs` | `describe` and `prepare` for a vCPU, `guest_cpuid` |
| `host_processor.rs` | `HostProcessor`: the features of a host, and their restriction to a profile |
| `features.rs` | additions and removals |
| `hyper_v.rs` | the leaves of the Hyper-V interface, for Windows |
| `topology.rs` | package, cores and caches |
| `extended_state.rs` | the size of the XSAVE area after a restriction |
| `registers.rs` | MSRs |
| `fitness.rs` | `check`, the comparison before a restore |
| `feature_words.rs`, `cpuid_table.rs` | conversion and modification of leaves |

## Tests

```bash
cargo test -p kiln-cpu    # on Linux or macOS
```

- The unit tests construct hosts with Intel and AMD processors, including features that the lab host
  does not have.
- `crates/kiln-vmm/tests/linux_guests/processors.rs` checks that Linux uses all vCPUs of a VM.
- The aarch64 tests limit the features of a KVM VM, and read the registers of its vCPUs.
- GitHub's runners have processors of both vendors. A workflow runs all guest tests there each
  night, and moves guests between processor models.

## Design decisions

- [0073](../../docs/decisions/0073-tests-on-other-processors.md): tests on GitHub's runners
- [0094](../../docs/decisions/0094-cpu-profiles.md): CPU profiles
- [0117](../../docs/decisions/0117-aarch64-cpu-profiles.md): CPU profiles for aarch64
- [0169](../../docs/decisions/0169-fewer-exits-during-a-linux-boot.md): the microcode revision
