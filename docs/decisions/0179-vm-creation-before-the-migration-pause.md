# 0179: VM creation before the migration pause

**Context.** After [0178](0178-direct-transfer-of-migrated-memory.md), the pause of a migrated guest
was 6.0 ms on an Intel Pentium J5040. The destination spent about 4 ms of it, because it
created the VM only after the machine state had arrived. `kiln serve` already prepares an empty VM
before it accepts requests ([0071](0071-a-server-makes-ready-what-every-vm-needs.md)), but the
arrival of a migration did not use it.

**Choice.** The destination prepares everything that does not depend on the machine state before it
accepts the transfer, while the guest still runs on the source:

- the VM, its first vCPU and its first PCI devices, which `kiln serve` has usually prepared already;
- the RAM of the guest, whose layout is in the first message of the source;
- the description of the host CPU.

Images of pmem devices are still added after the state has arrived. The destination can open them
only when the source has released their locks.

**Result.** Medians of 30 interleaved runs on an Intel Pentium J5040 server, with 95% intervals, for
a 512 MiB guest that has used 200 MiB:

| | Before | Kiln | Cloud Hypervisor 55.0 |
|---|---:|---:|---:|
| Pause of a computing guest | 6.0 ms (4.8–6.8) | **3.8 ms** (3.6–3.8) | 8.3 ms (8.2–8.4) |
| Pause of a guest that rewrites 64 MiB in a loop | 19.7 ms (18.7–20.4) | **17.1 ms** (16.8–17.4) | 30.1 ms (30.1–30.3) |

The values in the column "Before" are from an earlier run on the same day.

**Alternatives.**

- *Creation of the devices before the state arrives.* It would need the disk images, which the
  source still has locked.
- *Transfer of the machine state in an early pass, and again during the pause.* The destination
  could then create all vCPUs in advance. This adds a message to the protocol, for an unmeasured
  gain.
