# 0094: CPU profiles

**Context.** A guest can move only to hosts that have every CPU feature it found at boot. Fleets
have several processor models. Firecracker has static templates for a few AWS processors, which are
deprecated, and custom templates that set individual CPUID and MSR bits. Cloud Hypervisor has an
experimental profile, a file that must be present and unchanged on every host.

**Choice.** `cpu.profile` in the spec is an allowlist of named features. It can start from a level
of the x86-64 psABI. `kiln cpu profile`, `kiln cpu common` and `kiln cpu check` create and test
profiles.

- **An allowlist, not a mask.** A mask clears the bits that its author knew. A new processor adds
  bits, which then reach guests unnoticed and bind them to that processor. With an allowlist, an
  unknown feature stays hidden.
- **Names, not bits.** The names are those of `/proc/cpuinfo`, so a profile can be reviewed, and
  compared with what a guest shows. Errors use the same names. The dependencies between features are
  those of Linux, so a profile cannot describe a processor that no kernel expects.
- **Part of the spec.** The API, `kiln inspect` and snapshots contain the profile. No host needs a
  file.
- **psABI levels, not cloud instance types.** Distributions already build for the levels.
- **`IA32_ARCH_CAPABILITIES` is compared at restore, with or without a profile.** KVM accepts any
  value. A guest that was told `mds_no` would otherwise run without the mitigation on an affected
  host. For `rsba` and `rrsba`, whose presence means that the processor is affected, the comparison
  is reversed.
- **A zero register that the host lacks is ignored at restore.** Each processor has its own set of
  MSRs. The features have been compared by then, so the guest cannot know such a register.
- **`IA32_PERF_CAPABILITIES` is zero unless the guest sees performance counters.** KVM fills the
  register from the host even if the guest cannot read it, and other processor models refuse the
  value. Snapshots of format 1 can contain the host's value, and a restore clears it.

**Rejected.**

- *Setting arbitrary CPUID and MSR bits*, as in Firecracker's custom templates. A user can then
  advertise a feature that the host lacks, and the result cannot be checked.
- *A default profile.* Most users have one kind of host, and would lose performance.
- *One capability value for each level*, such as "affected by everything". Guests on recent
  processors would pay for mitigations that no host of the fleet needs. `kiln cpu common` computes
  the value for the actual fleet.

**Known limits.**

- The lab has one x86-64 processor model. The nightly workflow `kvm.yaml` therefore moves a guest
  between GitHub's machines (`lab/test-scripts/move-guest.sh`). GitHub assigns their processors, so
  a run can consist of machines with the same model.
- Capabilities of nested virtualization are not compared, so `vmx` and `svm` are not in any level.
