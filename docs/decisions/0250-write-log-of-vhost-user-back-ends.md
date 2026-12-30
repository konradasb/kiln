# 0250: Write log of vhost-user back ends

**Context.** The back end of a [vhost-user device](0139-vhost-user-devices.md) writes to the guest
memory without KVM and without Kiln. The logs of both therefore lacked these writes, with the
following results:

- A snapshot paused the VM until its memory was written.
- Kiln refused `memory.track_changes`, the reclaim of free memory and migrations.

The protocol has a log for this purpose (`VHOST_F_LOG_ALL` and
`VHOST_USER_PROTOCOL_F_LOG_SHMFD`). libvhost-user, DPDK and the crates of rust-vmm support it.

**Choice.** The back ends record their writes in a file that they share with Kiln. The entries
become a part of the written pages that `GuestMemory::take_written_pages` returns, so snapshots,
reclaim and migrations use the same code for all devices.

*The log*

- **The log has one bit for each 4 KiB page of the guest address space**, as the protocol requires.
  It is a sealed memfd, so a back end cannot shrink it. All back ends of a VM share one log.
- **It covers 1 TiB more than the RAM**, for pmem devices that are added later. libvhost-user ends
  the back end if a write is outside the log. The file has 32 MiB for this part, of which the host
  allocates only the pages in use.
- **Kiln creates the log with the guest memory**, if that memory is shared. The confined process
  needs no further system calls.
- **The entries are untrusted.** Kiln ignores bits outside the RAM. A wrong bit causes an
  unnecessary copy of a page, or an outdated page in the snapshot. A back end can change the memory
  of the guest anyway.

*Start and end*

- **The log is active only while an operation needs it**, because each entry is an atomic write to
  shared memory. With `memory.track_changes`, it is active from the first snapshot or restore on.
- **The back end changes its log while it serves the queues.** Kiln sends `SET_LOG_BASE`, then
  `SET_FEATURES` with `VHOST_F_LOG_ALL`, and then `SET_VRING_ADDR` for each queue with the flag for
  the used ring. QEMU sends the same sequence.
- **The VM process waits up to 5 s for all back ends together**, and only then clears the log and
  copies the first page. If a back end does not reply in time, the operation fails, and the VM
  continues.
- **The content of the reply to `SET_LOG_BASE` is ignored.** The specification does not define it,
  and its size differs between the implementations.

*Writes that are missing in the log*

All pages count as written once in these cases:

- *A back end is lost while its log is active, or before.* It may have ended between a write and the
  entry. If it only did not respond in time, it may have written until the next back end was
  connected, or until the queues came to rest. The pages count as written at that time.
- *A back end receives a new memory table while its log is active*, for an added or removed pmem
  device. Back ends with the crates of rust-vmm lose the log with each table. Kiln passes the log
  again, but the back end may have written in between.

*Back ends without the log*

| Operation | Result |
|---|---|
| Snapshot | possible. The VM is paused until its memory is written, as before |
| Creation or restore of a VM with `memory.track_changes`, or adding the device to it | fails with [KILN-E0421](../errors.md#kiln-e0421) |
| Reclaim of free memory | fails with [KILN-E0516](../errors.md#kiln-e0516) |
| Migration | fails with [KILN-E0519](../errors.md#kiln-e0519) |

If a back end with the log is replaced by one without it while the log is active, the device waits
for another back end.

**Limits.**

- *`lifecycle.forkable` is still refused.* A child would share its memory with the parent.
- *A migration connects to the back end of the destination during the pause.* A missing back end is
  detected only after the copy. The guest then continues on the source.
- *Kiln does not announce the MAC address of a vhost-user network card after a migration.* The
  frames of the card do not pass through Kiln.
- *A back end can end if it writes to a pmem device more than 1 TiB after the RAM* while the log is
  active.

**Rejected.**

- *One log for each back end.* Kiln would have to read all of them, and the protocol permits a
  common one.
- *A log that is always active.* The guest would pay for operations that it may never need.
- *Write protection of the memory with `userfaultfd` in the back end.* It needs the cooperation of
  the back end too, and no implementation supports it.
- *A pause of the VM for the start of the log.* The protocol permits the change while the queues are
  served.
