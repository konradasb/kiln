# 0162: SVE in aarch64 guests

**Context.** The scalable vector extension (SVE) has vectors of 16 to 256 bytes. Graviton3 and
Neoverse V1 have vectors of 32 bytes, and Graviton4 has SVE2 with vectors of 16 bytes. KVM offers
SVE only if the VMM requests it for each vCPU (`KVM_ARM_VCPU_SVE`), selects the vector lengths, and
then finalises the vCPU (`KVM_ARM_VCPU_FINALIZE`). After that, the lengths are constant. Every vCPU
of a VM must have the same choice. Kiln requested no SVE before, because no test host had it
([0113](0113-aarch64-kvm-backend.md)).

Cloud Hypervisor 55 requests SVE if the host has it. Firecracker 1.19 requests it only for a custom
CPU template with this option.

**Choice.**

1. **A guest has SVE if the host has it**, like every other feature of the processor.
2. **The guest has all vector lengths of the host.** Kiln leaves the selection of KVM unchanged.
3. **A CPU profile can hide SVE** with the feature name `sve`. Kiln then creates the vCPUs without
   SVE. A write to the feature register cannot hide it, so this works on every kernel. The other SVE
   features have no names, because they follow from the processor model, which a profile fixes.
4. **A restore creates vCPUs like the saved ones.** A snapshot of a guest without SVE restores on a
   host with SVE, and the guest still has none. The opposite case is an error that names `sve`
   (KILN-E0501).
5. **The vector lengths of a snapshot are compared with those of the host.** They can differ only if
   the kernel of one host limits them, which the error states.

**Rejected.**

- *SVE only on request*, like nested virtualization. Programs select SVE code at run time, so a
  default without SVE would be a silent loss of speed.
- *A field for the maximum vector length.* It would allow a move between processor models, which
  Kiln does not support for other reasons ([0117](0117-aarch64-cpu-profiles.md)).

**Consequence.** The state of a vCPU contains the 50 registers of SVE instead of the 32 vector
registers of 16 bytes. KVM transfers each of the 32 scalable vectors in 256 bytes, even if the
processor has shorter ones, so the register contents grow by about 8 KiB per vCPU.
