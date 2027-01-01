# 0316: State of the RTC in snapshots

**Context.** The real-time clock of an x86-64 guest has an index register at port 0x70 and a data
register at port 0x71. A guest writes the number of a register to the first port, and then reads the
second. Seconds, minutes and hours are separate registers, so Kiln returns the same time for 500 ms
after the first read. Snapshots contained neither the index nor this time. A guest saved between the
two accesses read the seconds after a restore, whatever register it had selected. A guest saved
between two fields combined them from different times.

**Choice.** Format 4 contains both, in the optional field `clock` of the board:

- **`index`** is the selected register.
- **`held_unix_seconds`** is the time that the guest is reading, if it is still valid at the time of
  the snapshot.
- **A restored time is valid for 500 ms from its first read,** because the guest can stay paused
  after the restore.
- **Snapshots without the field** select register 0 and have no such time, as before.
- **The index is masked** to the 7 bits that the port has, because a snapshot is untrusted.

Forks and migrations transfer the same state. The clocks of aarch64 return the time in a single
access, and need no state.

**Rejected.**

- *Only the index.* The guest could still combine the fields of two times, which can be months apart
  after a restore.
- *The time since the first read.* The validity would depend on the length of a pause after the
  restore.

**Limits.** A guest saved within 500 ms of a read gets this earlier time again in its next read. A
read of status register A ends the validity. Linux reads this register between two reads of the
seconds, and starts again if they differ.
