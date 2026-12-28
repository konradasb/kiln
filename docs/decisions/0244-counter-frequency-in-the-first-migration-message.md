# 0244: Counter frequency in the first migration message

**Context.** A guest measures the frequency of its time stamp counter (x86-64) or reads that of its
system counter (aarch64) once during its boot. The frequency must therefore stay the same on the
destination of a migration. An x86-64 host with another frequency needs TSC scaling, and no aarch64
processor can scale the counter for a guest. The outline of the VM
([0175](0175-live-migration-by-precopy.md)) contains the CPU features of the guest, but not this
frequency. An unsuitable destination refused the VM only after the transfer of its whole memory and
the pause of the guest.

**Choice.** The source announces the frequency in Hz, as the optional field `counter_hz` of the
first message:

```json
{ "kiln_migration": 1, "counter_hz": 1996800000 }
```

- **Every version ignores unknown fields in the first message.** The outline and all later messages
  are strict: Kiln 1.0 refuses a VM whose outline has an unknown field. The version of the protocol
  stays at 1, so both sides can still be Kiln 1.0.
- **The destination checks the frequency before it accepts the VM,** with its first vCPU, which it
  creates in advance anyway ([0179](0179-vm-creation-before-the-migration-pause.md)). The rules are
  those of a restore. On x86-64, a difference of up to 250 parts per million needs no scaling.
- **The check of the machine state remains.** It covers a source without the field, and an incorrect
  announcement. The error code is the same.

**Rejected.**

- *A field in the outline,* next to the CPU features. A destination with Kiln 1.0 would refuse every
  VM.
- *Version 2 of the protocol.* It would have the same effect, because Kiln 1.0 refuses later
  versions.
- *The frequency among the CPU features.* On x86-64, CPUID leaf 0x15 can describe it, but not on all
  processors. The description of the CPU is as strict as the outline.
