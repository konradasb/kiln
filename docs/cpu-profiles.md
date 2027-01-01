# CPU profiles

A guest examines its processor once, at boot, and relies on the result until it shuts down. By
default a guest sees every CPU feature that the host offers. A snapshot of that guest can be
restored only on hosts with the same features. A CPU profile limits the guest to the features that
all hosts of a fleet have, so that its snapshots can be restored on any of them.

```sh
kiln run -f vm.toml --cpu-profile x86-64-v3    # a level, for processors of one generation
kiln run -f vm.toml --cpu-profile fleet.json   # a profile of your own hosts
```

## Configuration

A profile is the `cpu.profile` table of the spec. `--cpu-profile` fills it in from a level or a JSON
file. The profile becomes part of the VM and of its snapshots, so no file has to be kept on the
hosts.

```toml
[cpu.profile]
level = "x86-64-v3"
features = ["sha_ni", "adx"]
without = ["rtm"]
```

| Field | Meaning |
|---|---|
| `architecture` | `x86-64`, the default, or `aarch64` |
| `level` | One of the [levels](#levels). Only for x86-64 |
| `features` | Features that the guest gets in addition to those of `level`. The host must have all of them |
| `without` | Features that the guest does not get. Features that depend on them are hidden too |
| `vendor` | `intel` or `amd`. The host's processor must be from this vendor. Only for x86-64 |
| `signature` | `family`, `model` and `stepping` of the processor that the guest sees. Only for x86-64 |
| `midr` | `MIDR_EL1` of the host's processor, for example `0x413fd0c1`. Only for aarch64 |
| `address_bits` | Physical address width, 36 to 52 bits |

- **With `level` or `features`, the profile is an allowlist.** The guest gets nothing else.
- **With neither**, the guest gets everything that the host offers, apart from `without`. This hides
  a single feature: `--set 'cpu.profile.without=["avx512f"]'`.
- **Feature names are those of `/proc/cpuinfo`.** Features that Linux does not show there have the
  name of the kernel's constant in lower case, for example `kvm_steal_time` or `mds_no`. On aarch64,
  they have the name of the Arm Architecture Reference Manual, for example `hafdbs` for
  `FEAT_HAFDBS`.
- **A feature needs its dependencies.** A profile with `avx2` and without `avx` is rejected.

## Profile for a fleet

Run `kiln cpu profile` on each kind of host, and combine the results:

```sh
kiln cpu profile >one.json                     # on the first host
kiln cpu profile >two.json                     # on the second host
kiln cpu common one.json two.json >fleet.json  # anywhere
kiln run -f vm.toml --cpu-profile fleet.json
```

`kiln cpu common` combines the profiles as follows:

- **Features:** the intersection.
- **Vulnerabilities:** a guest is told that its processor is immune to a vulnerability only if the
  processors of all hosts are.
- **Processor model:** that of the host with the most vulnerabilities. Kernels also select
  mitigations by model.
- **Physical address width:** the smallest.

All hosts need processors from the same vendor. A guest cannot move between Intel and AMD, or
between x86-64 and aarch64. Aarch64 hosts need the same processor model ([below](#aarch64)).

`kiln cpu check fleet.json` tests whether a host meets a profile. If the host does not, creating a
VM fails with [`KILN-E0417`](errors.md#kiln-e0417), which lists the missing features.

## Levels

For hosts with processors of the same generation, a level is enough:

```sh
kiln run -f vm.toml --cpu-profile x86-64-v3
```

| Level | Required features | Processors | Nearest Firecracker template |
|---|---|---|---|
| `x86-64-v2` | SSE4.2, SSSE3, POPCNT, CMPXCHG16B | Since about 2009 | C3, which also has AVX |
| `x86-64-v3` | AVX2, BMI, FMA, F16C, MOVBE, XSAVE | Intel since Haswell, AMD since Zen | T2, T2A, T2CL, T2S |
| `x86-64-v4` | AVX-512 F, BW, CD, DQ and VL | Intel servers since Skylake, AMD since Zen 4 | |

The levels are those of the x86-64 psABI, for which distributions and compilers build. The guest
gets the following:

- **Required features.** Without one of them, the VM is not created.
- **Optional features, if the host has them:** paging features such as PCID and SMEP, the
  interfaces for mitigations, and the paravirtual features of KVM.
- **The host's vulnerabilities**, from `IA32_ARCH_CAPABILITIES`.

Everything else is hidden, including features of processors released after this version of Kiln.

**A level hides new instructions, not differences between vulnerabilities.** A guest that booted on
a processor without a vulnerability cannot be restored on one that has it, and Kiln refuses the
restore. If the hosts differ in this respect, use `kiln cpu common`.

## Aarch64

On aarch64, a guest can move only between hosts with the same processor model, as given by the
register `MIDR_EL1`. A guest kernel enables the workarounds for the errata of that model at boot,
and KVM before Linux 6.15 cannot present another model. Hosts of one model can still differ in their
features, because each version of KVM offers more of them. A profile hides these differences:

```toml
[cpu.profile]
architecture = "aarch64"
without = ["ecv", "tcr2"]
```

- **The commands are the same:** `kiln cpu profile`, `common` and `check`.
- **The host needs Linux 6.7** to hide a feature or to limit the physical addresses. On an older
  kernel, or for a feature that the kernel cannot hide, creating the VM fails with
  [`KILN-E0417`](errors.md#kiln-e0417), which names the features or the address sizes. The exception is `sve`, which every kernel can hide.
- **`sve` stands for the whole scalable vector extension.** A guest with `sve` also has the parts
  that its processor model has, such as `sve2` or `svebf16`.
- **A profile does not contain features that no kernel can hide**, such as `fp`, `asimd` and pointer
  authentication (`paca`, `pacg`). They follow from the processor model.
- **There are no levels.**

## Requirements of a snapshot

`kiln cpu check` compares this host with the guest in a snapshot, before you move or restore the
snapshot. The argument is a snapshot directory, a file with a stream, or `-` for a stream on
standard input:

```sh
kiln cpu check web.snapshot
ssh other kiln snapshot create web - | kiln cpu check -
```

The comparison is [that of a restore](#checks-at-restore), and the error lists the missing features.
The command also checks the frequency of the time stamp counter. It reads only the machine state,
and does not check the memory, the disks and the other resources of the VM.

`kiln snapshot inspect` prints what the snapshot requires, on any host and also on a Mac. The field
`cpu` of the JSON output uses the names of a profile:

```sh
kiln snapshot inspect web.snapshot | jq .cpu
kiln snapshot inspect web.snapshot --output table
```

| Field | Meaning |
|---|---|
| `vendor` | The vendor of the processor. Only for x86-64 |
| `midr` | The processor model, `MIDR_EL1`. Only for aarch64 |
| `address_bits` | The minimum physical address width |
| `features` | The features that the host must have |
| `unnamed_features` | Other required features, for which this version of Kiln has no name, by their position. Only for x86-64 |
| `excluded_vulnerabilities` | Vulnerabilities that the host must not have. Only for x86-64 |

## Checks at restore

With or without a profile, Kiln compares the guest's processor with the host's before a restore. The
restore fails with [`KILN-E0501`](errors.md#kiln-e0501) in these cases:

- The host lacks a feature that the guest knows.
- The host has a vulnerability that the guest was told it does not have.
- The host has fewer physical address bits.
- The guest has performance counters, and the host has fewer or narrower ones. Only on x86-64.
  `kiln cpu check` does not compare them.
- The vendor differs or, on aarch64, the processor model.

## Limits

- **A profile is not a security boundary.** Most hidden instructions still execute if a guest
  ignores the description of the processor and tries them.
- **The time stamp counter keeps the frequency of the first host.** A host with another frequency
  must support TSC scaling, as most server processors do.
- **The processor name in `/proc/cpuinfo` is that of the first host**, also with a `signature`.
- **Performance counters** cannot be combined with an allowlist, because they differ between
  processor models.
- **[Nested virtualization](nested-virtualization.md)** cannot be combined with an allowlist for the
  same reason. `vmx` and `svm` are not part of any level or of the output of `kiln cpu profile`.

## Internals

| Crate | Content |
|---|---|
| [`kiln-cpu-profile`](../crates/kiln-cpu-profile/README.md) | profiles, levels, the comparison with a host, and the processor as a guest detects it |
| [`kiln-cpu`](../crates/kiln-cpu/README.md) | the features and registers of vCPUs |

Decision records:

- [0094](decisions/0094-cpu-profiles.md): CPU profiles
- [0117](decisions/0117-aarch64-cpu-profiles.md): CPU profiles for aarch64
- [0162](decisions/0162-sve-in-aarch64-guests.md): SVE in aarch64 guests
