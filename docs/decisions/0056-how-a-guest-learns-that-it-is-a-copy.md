# 0056: Clone detection in the guest

**Context.** Two guests restored from one snapshot start with identical memory. Their kernels then
produce the same random numbers, and therefore the same keys, tokens and names. Linux has two
drivers for this: `vmgenid`, which reseeds the kernel's random number generator, and `ptp_vmclock`,
which exposes to programs a page containing a number that changes. Firecracker has both devices,
and Cloud Hypervisor has the first.

**Choice.**

- **Both devices, always.** There is no setting. A guest without the drivers does not notice them.
- **An identity belongs to a machine, not to a guest.** Each machine has a new identity, made of 40
  random bytes generated when the machine is created. It is not stored in the snapshot, so two
  machines cannot share one because somebody forgot to change it. It survives a pause and a guest
  reboot.
- **The identity is not in guest RAM.** It occupies two dedicated pages at `0xfeb00000`, which are
  read-only to the guest. As a result, a restore can change it without first reading the
  surrounding 2 MiB from the snapshot, no part of it is included in an incremental snapshot, and no
  guest can alter what its own programs are told.
- **The generation ID has its own page.** Programs can map the clock page, and must not see the seed
  material for their kernel's random number generator. For the same reason, the generation ID is
  never logged.
- **One interrupt for both devices**, number 6, through the device that also has the power button.
  If the guest has the interrupt masked, as during boot, the I/O APIC holds it pending.
- **The guest is notified immediately before it first runs**, not when it is restored. A VM can be
  restored, wait, and be snapshotted again. A VM restored from that later snapshot is notified once.
- **The clock does not provide the time.** It declares this itself, as the specification permits.
  Keeping it accurate would require correcting it for as long as the VM runs, and Linux already gets
  the host's time from KVM.

**Rejected.**

- *Pages in the region of the first MiB that holds the tables.* This needs no memory slot, but has
  all the disadvantages that the dedicated pages avoid.
- *Counters that increment by one*, as in Firecracker's clock. Two VMs restored from one snapshot
  then both get the same next number, and a program that compares notes with its counterpart in the
  other VM cannot tell them apart.

**Evidence.** Two clones of a Linux guest each report once that they have reseeded their random
number generator. They then return random bytes that differ from the original guest's and from each
other's, and have different values in all three changing fields of the clock. The original guest
reports nothing of the kind after a pause. Without the interrupt, both tests fail. Linux with three
vCPUs still resumes without complaint when it is moved dozens of times, starting from its first
millisecond. In ten runs on an Intel Pentium J5040 server, cold boot took 113.0 ms with both devices
and their drivers (Firecracker 116.7 ms), and a lazy restore still took 13 to 15 ms.

**Known limits.**

- Linux reseeds its random number generator when it handles the interrupt. Code that runs before
  then, for a moment after the restore, can still get the same numbers as another clone. Both other
  projects have the same gap, and only the guest kernel can close it.
- Programs with their own random number generators have to check `/dev/vmclock0`, or ask the kernel
  every time. Few libraries do so yet.
- Linux has had the first driver since 5.18, and the second since 6.13.
