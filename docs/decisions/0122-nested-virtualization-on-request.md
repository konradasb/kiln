# 0122: Nested virtualization on request

**Context.** KVM offers its guests the virtualization instructions of the processor by default, and
Kiln passed them on to every guest. This was neither documented nor a decision. Firecracker 1.19.0
does not support nested virtualization, and advises operators to disable it in KVM. Cloud Hypervisor
55.0 has the option `nested` for its vCPUs, which is off by default.

**Choice.** The field `cpu.nested_virtualization` enables it, and the default is `false`.

- **The reason is the attack surface.** Kiln is for untrusted guests. The emulation of VMX and SVM
  is one of the most complex parts of KVM, and has had vulnerabilities that gave a guest access to
  the memory of the host (CVE-2021-3653, CVE-2021-3656). Few guests need it.
- **Hiding the CPUID feature is effective.** KVM treats `CR4.VMXE` and `EFER.SVME` as reserved bits
  if the CPUID table of the vCPU lacks the feature (`x86.h` and `x86.c` of Linux 6.12). Without
  these bits, the instructions fail.
- **A host without the feature is an error** with its own code, KILN-E0419, because the fix is a
  setting of the host. A guest that finds no `/dev/kvm` would be much harder to diagnose.
- **A CPU profile with a list of features excludes it.** The capabilities of nested guests are in
  registers that differ between processor models, and a profile cannot describe them. `vmx` and
  `svm` in `cpu.profile.features` are an error that names the field, so that there is one way to
  enable the feature.

**Compatibility.** A guest from a snapshot of an earlier release keeps the instructions, because the
snapshot contains its CPUID table. After a reboot, it no longer has them. New VMs that need nested
virtualization must now request it.

**Evidence.** In a test on the lab host, Kiln runs in a guest and starts a VM that computes
checksums of a file in its memory. The outer VM is saved, and restored lazily and eagerly. An
incremental snapshot of it is then created and restored. The nested guest continues each time, and
all checksums are equal.

The boot time does not change. The median time from the start of `kiln run` to the reboot of Linux
is 146.4 ms without and 145.6 ms with the setting (lab host, 40 alternating runs each, 24 December
2026, quartiles 143.9 to 156.2 ms and 143.9 to 148.4 ms).

**Not included.**

- aarch64. KVM offers it on few processors, and no test host has it.
- A test on AMD.
