# 0117: CPU profiles for aarch64

**Context.** Decision 0094 defines CPU profiles for x86-64. An aarch64 guest finds its features in
the registers `ID_AA64*_EL1`. KVM creates the values of these registers. Since Linux 6.7, a VMM can
lower most fields before the first vCPU runs, and `KVM_ARM_GET_REG_WRITABLE_MASKS` returns the
fields. A VM has one set of registers for all vCPUs. KVM refuses a restore if a value is higher than
that of the host, with an error that does not name the feature.

Firecracker 1.19 has one static template for aarch64, which gives a Neoverse V1 the features of a
Neoverse N1, and custom templates that set the bits of registers. Cloud Hypervisor 55 has no CPU
profile for aarch64.

**Choice.** `cpu.profile` has the same form as on x86-64: an allowlist of named features.

- **`architecture` selects the names.** The default is x86-64, which keeps existing documents valid.
  The default is not the architecture of the computer, because a spec must have the same meaning on
  the server and on a Mac that checks it.
- **A feature is a value of a field.** The table of `kiln-cpu-profile` gives each value a name, for
  example `sha512` for the value 2 of the field `SHA2`. A value includes all lower ones, so `sha512`
  requires `sha2`. There are no other dependencies: Linux examines each field separately.
- **The names are those of `/proc/cpuinfo`**, and otherwise those of the Arm Architecture Reference
  Manual.
- **Only fields that KVM can change have names.** The others follow from the processor model.
- **The processor model must be the same.** `kiln cpu profile` records `MIDR_EL1`, and
  `kiln cpu common` rejects hosts with different models.
- **A feature that KVM cannot hide is an error**, not a warning. The guest would otherwise depend on
  a feature that the profile excludes.
- **The features are compared before a restore**, with or without a profile. The error names the
  missing features (KILN-E0501).

**Rejected.**

- *Different processor models with a common `MIDR_EL1`.* Linux 6.15 lets a VMM change the register.
  The guest then lacks the workarounds for the errata of the real processor, unless its kernel asks
  for the list of models in a hypercall. Kiln does not support this.
- *Hidden pointer authentication.* A VMM can disable it when it creates the vCPUs. Hosts with the
  same model all have it.
- *Levels such as `armv8.2-a`.* Hosts with different models cannot exchange guests, so a level has
  no use.

**Tests.**

- A property test applies random profiles to random register values, and checks that a guest gets
  exactly the chosen features.
- `a_limited_vm_lacks_the_features_in_all_vcpus` limits a VM of KVM.
- `hidden_features_stay_hidden` compares `/proc/cpuinfo` of a guest after its boot, after a restore
  and after a new start of the VM.
- `a_reboot_of_the_guest_preserves_the_profile` covers the reboot in the confined process of the VM,
  whose system call filter must allow the query for the writable fields.

**Known limit.** The lab has one aarch64 host, an Apple M4 with nested virtualization. A move
between hosts with different kernels is therefore not tested.
