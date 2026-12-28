# kiln-cpu-profile

CPU profiles: allowlists of the CPU features that a guest gets, so that it can move between hosts
with different processors.

**Used by** `kiln-spec` (the `cpu.profile` table), `kiln-cpu` (applies a profile),
`kiln-command-line` (`kiln cpu`) · **All platforms** · **No `unsafe`**

[`docs/cpu-profiles.md`](../../docs/cpu-profiles.md) explains how to use profiles. This page
explains how they work.

## The problem

A guest kernel examines its processor once, at boot. It then patches itself for the features that it
found, and programs in the guest do the same. If the guest is restored on a host without one of
these features, it runs into an instruction or a register that does not exist.

The lab host, an Intel Pentium Silver J5040 with Linux 6.12, offers its guests 88 features that Kiln
knows by name. A guest without a profile depends on all of them. With the profile `x86-64-v2` it
gets 72: the features of the level, the paravirtual features of KVM and the interfaces for
mitigations. The other 16, such as `sha_ni` and `rdseed`, stay hidden.

## Background: how a guest learns about its processor

1. **`cpuid` is an instruction that answers questions.** The guest puts a function number in EAX and
   sometimes an index in ECX. The processor answers in EAX, EBX, ECX and EDX. Many of these 32-bit
   words are lists of features, with one bit for each. AVX2, for example, is bit 5 of EBX for
   function 7, index 0.
2. **In a guest, the VMM decides on the answers.** `cpuid` exits to KVM, which looks up a table that
   the VMM has set. `KVM_GET_SUPPORTED_CPUID` returns what the processor and KVM can offer. A VMM
   that passes this table on unchanged ties the guest to that host.
3. **`IA32_ARCH_CAPABILITIES` lists immunities.** This register has bits such as `mds_no`: "this
   processor is not affected by MDS". A guest that reads the bit leaves out the mitigation. If it
   then moves to an affected processor, it is vulnerable and does not know. Two bits, `rsba` and
   `rrsba`, have the opposite meaning: the processor is affected.

**Aarch64** has no such instruction. A guest reads the registers `ID_AA64*_EL1` instead. They
consist of 4-bit fields, and each field contains the version of an extension: the value 1 of the
field `SHA2` stands for SHA-256, and the value 2 adds SHA-512.

## How it works

```mermaid
flowchart LR
    H[host's CPUID table and<br>IA32_ARCH_CAPABILITIES] -->|kiln-cpu| O[offered features<br>FeatureSet]
    P[CpuProfile<br>from the spec] --> C{choose}
    O --> C
    C -->|all there| G[features of the guest]
    C -->|something missing| E[error with the names]
    G -->|kiln-cpu| T[guest's CPUID table and<br>IA32_ARCH_CAPABILITIES]
```

- **`FeatureSet` is a set of bits.** It has the 23 words that contain features, 21 from `cpuid` and
  two from the register. Union, intersection and difference are operations on words.
- **`feature_table.rs` gives the bits their names**, those that Linux shows in `/proc/cpuinfo`.
- **`dependencies.rs` knows which feature needs which**, as Linux does. Hiding `avx` also hides
  `avx2` and everything that builds on it.
- **`CpuProfile::choose` selects the guest's features** from those of a host:
  - With a `level` or `features`, the result has only what the profile lists. If the host lacks a
    required feature, the result is an error.
  - Otherwise, the result is everything that the host offers, apart from `without`.
- **`CpuProfile::common` computes the profile of a fleet**: the intersection of all features, except
  that `rsba` and `rrsba` are included if any host has them.

This crate never asks a processor anything. `kiln cpu common` therefore works on any computer, and a
spec can be checked on a Mac.

**On aarch64**, the module `aarch64` has the same parts:

- `ArmFeatureSet` is a set of features, each of which is a value of a field. A value includes all
  features of the lower ones, and there are no other dependencies.
- `ArmFeatureSet::limit` converts a set to the value of a register.
- Only the fields that KVM can change have names. The others follow from the processor model, which
  must be the same on all hosts.

## Unknown features

A processor newer than this version of Kiln has bits without a name. In a profile with a level or a
list, they stay hidden. `kiln cpu profile` prints a warning with their location, for example
`bit 30 of EAX in CPUID 0x7.1`, and leaves them out.

## Compared with Firecracker and Cloud Hypervisor

| | Kiln | Firecracker 1.19 | Cloud Hypervisor 55 |
|---|---|---|---|
| Form of a profile | list of allowed features by name | bit filters for CPUID and MSRs | mask and replacement values for CPUID and MSRs |
| Features of newer processors | hidden | reach the guest if the filter does not cover them | reach the guest if the mask does not cover them |
| Predefined profiles | `x86-64-v2`, `v3`, `v4` | six templates for AWS processors, deprecated | none |
| Location | in the spec and in snapshots | API request | file that every host needs, unchanged |
| Advertising a feature that the host lacks | rejected | possible | possible |

## Code map

| File | Contents |
|---|---|
| `profile.rs` | `CpuProfile`: the document, its checks and `choose` |
| `level.rs` | the features of each x86-64 level |
| `common_profile.rs` | the profile of several hosts, and the profile of one |
| `feature_set.rs` | `FeatureSet` |
| `feature_table.rs` | the words with features, and the name of each bit |
| `feature_word.rs` | where a word is: `cpuid` function, index and register |
| `detected_processor.rs` | `DetectedProcessor`: the processor as a guest detects it, from the answers of `cpuid` |
| `architecture.rs` | the architecture of a profile |
| `aarch64/` | the same parts for aarch64: `feature_table.rs`, `feature_set.rs`, `id_register.rs`, `detected_processor.rs` and `profile.rs`, `main_id.rs` for the processor model, and `address_size.rs` for the size of physical addresses |
| `dependencies.rs` | features that need others, and the parts of the XSAVE state that belong to them |

`kiln-cpu` reads the host's features, writes those of the guest, and compares a saved guest with a
host.

## Tests

```bash
cargo test -p kiln-cpu-profile          # on any platform
```

- Unit tests apply profiles to synthetic hosts of each level.
- A property test (`proptest`) computes the common profile of random hosts, and checks that it fits
  each of them.
- Another property test applies random aarch64 profiles to random register values.
- `crates/kiln/tests/background/cpu_profiles.rs` boots Linux with profiles, and compares the flags
  in its `/proc/cpuinfo`.

## Design decisions

- [0094](../../docs/decisions/0094-cpu-profiles.md): allowlists of named features, and the
  comparison at restore
- [0117](../../docs/decisions/0117-aarch64-cpu-profiles.md): the features of aarch64
