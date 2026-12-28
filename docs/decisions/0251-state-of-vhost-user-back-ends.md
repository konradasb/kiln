# 0251: State of vhost-user back ends

**Context.** The queues of a disk, a network card or an entropy source contain the whole state of
the device. The back ends of the other [vhost-user types](0139-vhost-user-devices.md) have state of
their own, such as the open files of a file system. Kiln therefore refused snapshots and migrations
of a VM with such a device.

The protocol can transfer this state (`VHOST_USER_PROTOCOL_F_DEVICE_STATE`). `virtiofsd` implements
the transfer, and QEMU and Cloud Hypervisor 55.0 use it.

**Choice.** A snapshot contains the state of each back end that has any. Kiln does not interpret the
state.

*Transfer*

- **Kiln requests the state while the VM is paused**, after the back end has returned all queues. It
  loads the state into a new back end before the device starts, as QEMU does.
- **The state passes through a pair of connected sockets**, which behaves like a pipe. The seccomp
  filters of the VM process already allow such a pair.
- **Kiln refuses a file of the back end for the transfer.** The protocol permits a back end to
  provide one. An operation on an unknown file could block the VM process without a limit.
- **All back ends of a VM together have 10 s and 32 MiB.** The thread that waits also serves the
  clients of the VM. The state of a VM is limited to 256 MiB, and each byte takes two hexadecimal
  digits.

*Failures*

| Failure | Result |
|---|---|
| A back end cannot save its state, or the state is too large | the snapshot fails, and the VM continues with the same connection |
| A back end does not reply to a message in time | the snapshot fails. Kiln closes the connection, because it could mistake a late reply for another one, and connects again |
| A back end cannot load a state | the restore fails, or the guest of a migration continues on the source |

*Format*

- **The state of the machine has a new optional field, `vhost_user`**, with one entry for each
  device. It is missing if no device has state, so other snapshots do not change. Earlier versions
  of Kiln refuse a snapshot with the field.
- **A restore requires the state exactly for the types that have any.** A device without its state
  would lose files that the guest has open.

*Back ends without the transfer*

- A snapshot and a migration fail with [KILN-E0516](../errors.md#kiln-e0516), as before.
- The creation of a VM with `lifecycle.panic_snapshot` fails with
  [KILN-E0421](../errors.md#kiln-e0421). Otherwise, the first panic would show the problem. The spec
  alone is valid, because only the back end shows whether it supports the transfer.

**Limits.**

- *A new back end after a loss starts without the state of the old one.* Kiln has no copy of it.
- *A crash dump does not contain the states.* Debuggers cannot use them.

**Rejected.**

- *The transfer for all types.* The state of a disk or network card is complete without it. passt,
  for example, transfers its TCP connections, which cannot continue twice after a restore.
- *A separate file for each state in the snapshot.* The states are small, and the metadata of a
  snapshot has a checksum.
- *The transfer in the thread of the device.* The device is at rest, and the control thread has to
  wait for the state in any case.
