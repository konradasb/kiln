# 0049: Guest state across snapshot and restore

**Context.** A restored guest must not be able to detect the restore, except through the clock. Its
in-flight state is spread across the vCPUs, KVM, the devices and guest memory. Each of these can
change the others until the last one is quiesced.

**Choice.**

- **Type-enforced ordering.** The vCPUs pause, the loader finishes and the devices are quiesced.
  Only then does a `RestingMachine` exist, and only a `RestingMachine` has a state. A device's last
  action may be to interrupt the guest, and pending interrupts are held in the vCPUs, so vCPUs are
  saved after devices. Restore runs in reverse: vCPUs are restored first, then the devices resume.
- **A register that KVM rejects is an error**, unless it already holds the saved value. A guest that
  resumes with a different value fails much later, and the cause is never found. The error names the
  register. A self-contradictory state is also rejected, with `KILN-E0501`.
- **Nested virtualization state is always saved.** Linux with KVM built in enables nested
  virtualization at boot, so nearly all our guests have some of this state, whether or not they run
  nested guests. Since [0122](0122-nested-virtualization-on-request.md), only guests with nested
  virtualization enabled have it.
- **One extra interrupt for each queue and for the serial port.** An interrupt in flight between a
  device and a vCPU is part of neither one's state. A driver that receives the extra interrupt
  checks its queue and finds nothing, which costs microseconds, once. A lost interrupt can stall a
  disk permanently.
- **Vsock connections are closed, and new ones wait until that is done.** The peers are sockets of
  the old process. The device notifies the driver, which closes all connections that are open when
  it handles the event. A host program that connected before then would lose its connection without
  a response, so host connections are accepted only after the driver has returned the event buffer.
- **Boot files may be missing.** A snapshot may be restored on a host that never had the kernel. The
  guest resumes, and only a reboot fails.

**Evidence.** A test migrates a Linux guest with three vCPUs to a new machine dozens of times,
starting in its first millisecond, while it boots, reads one disk and writes another. All data read
and written is correct, the guest clock never goes backwards, and the guest log shows no errors. On
each migration, the new machine's state is compared with the old one's before it runs. The two are
identical except for values that advance without the guest (the time stamp counter, the clock and
the time remaining on a timer) and the segment accessed bit, which KVM sets. On an Intel Pentium
J5040 server, KVM takes 168 us to get the state of a vCPU and 107 us to set it, and that state is 14
KB of JSON.

**Known limits.**

- A vsock driver that never returns event buffers gets no connections from the host after a restore.
  The Linux driver returns them.
- Guest time after a restore is covered in [0055](0055-what-time-it-is-after-a-restore.md), and
  clone detection by the guest in [0056](0056-how-a-guest-learns-that-it-is-a-copy.md).
- The guest kernel's shadow stack pointer is not saved. Guests are therefore offered neither shadow
  stacks nor branch tracking, both of which newer KVM versions support. No host is available to test
  them on.
