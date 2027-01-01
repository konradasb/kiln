# 0139: vhost-user devices

**Context.** vhost-user is a protocol between a VMM, the front end, and a process that implements a
virtio device, the back end. SPDK, DPDK, Open vSwitch, `virtiofsd`, `qemu-storage-daemon` and passt
are back ends. Firecracker 1.19.0 supports disks over vhost-user, without snapshots, reconnection or
a device reset. Cloud Hypervisor 55.0 supports disks, network cards, file systems and a generic
device.

The back end maps the guest memory and serves the queues itself. Kiln therefore sees neither the
requests nor the writes to memory, on which its snapshots, forks and memory reclaim depend.

**Choice.** The list `vhost_user` of the spec contains devices of nine virtio types. One generic
front end, the crate `kiln-vhost-user`, implements all of them.

*Memory*

- **The guest memory of such a VM is a shared, sealed memfd**, which a back end cannot shrink. A VM
  without vhost-user devices keeps private memory, which is faster
  ([0028](0028-private-guest-memory.md)).
- **The memory table contains no addresses of the VM process.** The protocol identifies queues by
  addresses of the front end. Kiln sends the guest address plus 2^44 instead, so a back end learns
  nothing about the address space layout of Kiln.
- **A restored VM loads its whole memory before it runs**, because a page fault of the back end
  would not reach the pager of Kiln.

*Connection*

- **Kiln connects when it creates the VM**, and fails if no back end listens (KILN-E0421).
- **Each device has a thread of its own**, because a message can block for up to 10 s. Its seccomp
  filter adds `sendmsg`, `recvmsg` and `socketpair` to that of a worker. The thread sleeps while the
  back end serves the queues.
- **After the loss of a back end, Kiln connects again every 100 ms** and repeats the whole
  handshake. The guest is not informed. Its requests wait.
- **No request is lost or repeated silently.** The used ring shows which requests the back end has
  returned. Those in flight are known in two cases:
  - The back end supports `INFLIGHT_SHMFD`, and keeps a record of them in shared memory.
  - The device is a network card, which returns buffers in order.

  In any other case, a device with outstanding requests reports `DEVICE_NEEDS_RESET`. *Update:* With
  a record, Kiln connects to a new back end only after the old one has closed its connection. An old
  back end that only did not reply in time can otherwise complete a write after the new one has
  repeated it, and replace newer data of the guest. Network cards do not wait.
- **A driver reset, a reboot and a stop of the VM do not wait for a lost back end.** A pause and a
  snapshot do, and can be cancelled. *Update:* A process can listen long before it answers. The
  thread therefore waits for the first answer in steps of 100 ms, between which it executes such
  commands.
- **The next guest does not boot while a failed back end keeps its connection open.** A back end that
  violated the protocol or did not reply in time can still write to the guest memory. *Update:* Kiln
  shuts down its half of the connection, waits up to 5 s for the end of the other half, and otherwise
  ends the VM with an error. The disks have been written before that. A back end that has exited
  needs no wait. After a reset by the driver alone, such a back end can still write to memory that
  the guest has reused.

*Snapshots*

- **Only the types `block`, `network` and `entropy` support snapshots.** The queues contain their
  whole state. The other types have state in the back end, which a snapshot would miss (KILN-E0516).
  This changed with [0251](0251-state-of-vhost-user-back-ends.md) for back ends that can save their
  state.
- **The VM is paused for the whole copy of its memory**, because the writes of a back end are not in
  the write log of KVM. This changed with [0250](0250-write-log-of-vhost-user-back-ends.md) for back
  ends with a log of their own.
- **Forks, `memory.track_changes` and the reclaim of free memory are refused** for the same reasons.
  Only forks still are, if the back end has a log.
  `memory.max` was refused too, until [0249](0249-hotplug-of-vhost-user-devices.md).

**Rejected.**

- *Fields of `[[disks]]` and `[[networks]]`, as in Firecracker and Cloud Hypervisor.* Most fields of
  a disk, such as `overlay`, `rate_limit` and `sync`, have no effect on a back end. A separate list
  has only fields that work.
- *Arbitrary virtio device IDs, as in Cloud Hypervisor.* Kiln must know the type to validate the
  number of queues, to decide whether a snapshot is complete, and to choose the PCI class.
- *`input` and `gpu` devices.* Writes to the configuration space select what an `input` device
  reports, and each write would block a vCPU for a round trip. A `gpu` device requires shared memory
  regions in a PCI BAR.
- *Repeating all outstanding requests of a disk without a record.* A repeated write could overwrite
  a later one.
- *Shared memory for every VM.* It would allow hotplug of vhost-user devices, but a guest with 4 KiB
  pages boots in 168.0 ms instead of 112.4 ms
  ([0028](0028-private-guest-memory.md)).

**Evidence.** Lab host (Intel Pentium J5040, Linux 6.12), guest with 1 vCPU and 256 MiB on CPUs 1 to
3, and `qemu-storage-daemon` 10.0.13 with `io_uring` as the back end. The 256 MiB raw image was in
the page cache. The table contains the range of 3 alternating runs of fio, 2 s each:

| 4 KiB random reads, 1,000/s | Kiln's own disk | vhost-user |
|---|---:|---:|
| Queue depth 1 | 44.1 to 44.9 | 24.6 |
| Queue depth 32 | 153.2 to 166.5 | 81.5 to 102.6 |

- **A VM that boots and powers off immediately** takes 219.8 ms instead of 152.9 ms (medians of 20
  alternating runs, on CPUs 2 and 3). The shared memory has 4 KiB pages, and the guest waits for the
  whole kernel image.
- **Tested back ends** are `qemu-storage-daemon` 10.0.13, `virtiofsd` 1.13.2 and passt.
- **A guest verifies its data** while its back end restarts every 20 ms.

**Costs.** One thread per device. Slower memory, as measured above, and a pause for as long as the
copy of the memory takes. A VM without these devices is unaffected.

**Known limits.**

- **The back end is trusted with the guest.** It can read and change the whole guest memory. It is
  not trusted with Kiln: every reply is validated and has a time limit, and the fuzz target
  `vhost_user` covers them.
- **A network card has no `reach`, metadata service or published ports.** The guest's frames do not
  pass through Kiln. Several queue pairs are the subject of
  [0248](0248-queue-pairs-of-vhost-user-network-cards.md).
- **vhost-user devices cannot be hotplugged.** [0249](0249-hotplug-of-vhost-user-devices.md) removes
  this limit for VMs with `memory.shared`.
- **The transfer of device state (`DEVICE_STATE`) is not used.** It would allow snapshots of the
  other types. The write log (`LOG_SHMFD`) is the subject of
  [0250](0250-write-log-of-vhost-user-back-ends.md).
