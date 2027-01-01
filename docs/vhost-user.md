# vhost-user devices

Another process can implement a virtio device of a VM: a storage stack such as SPDK, a virtual
switch such as Open vSwitch, or a file server such as `virtiofsd`. Kiln connects to this process,
the *back end*, over a Unix socket with the vhost-user protocol. The back end then serves the guest
directly from shared memory.

Kiln's own [disks](disks.md), [network cards](networks.md) and [shared
directories](shared-directories.md) need no other process. They are also faster with files and tap
devices, and support every feature of Kiln. Use vhost-user for what they cannot do, such as a disk
in the memory of SPDK.

Start the back end first. In this example, `qemu-storage-daemon` serves a disk image:

```sh
qemu-storage-daemon \
  --blockdev driver=file,node-name=disk,filename=data.raw \
  --export type=vhost-user-blk,id=export,node-name=disk,writable=on,addr.type=unix,addr.path=disk.sock

kiln run -f vm.toml --vhost-user type=block,socket=disk.sock
```

In the spec, the same device is:

```toml
[[vhost_user]]
type = "block"
socket = "disk.sock"
```

`virtiofsd` serves a directory:

```sh
virtiofsd --socket-path=fs.sock --shared-dir src --tag src
kiln run -f vm.toml --vhost-user type=file-system,socket=fs.sock
```

`virtiofsd` needs the option `--tag`. Without it, the device has no name in the guest, and Kiln
refuses it.

A VM with `lifecycle.hotplug` and [`memory.shared`](memory.md#shared-memory) can also [receive the
devices while it runs](hotplug.md#adding-a-vhost-user-device).

## Configuration

| Field | Content |
|---|---|
| `type` | `block`, `network`, `file-system`, `scsi`, `entropy`, `console`, `sound`, `i2c` or `gpio` |
| `socket` | The Unix socket on which the back end listens. A file descriptor is not possible, because Kiln connects again after a restart of the back end |
| `id` | The name of the device for commands and messages. The default is `vhost0` for the first device |
| `queues` | The number of queues. The default is the minimum for the type. `block`, `network`, `file-system` and `scsi` support up to 64 |
| `queue_size` | The maximum number of descriptors in a queue, a power of two from 16 to 1024. The default is 256 |
| `mac` | The MAC address of a `network` device. The default is a generated address |

**A network card with several queue pairs** has two queues for each pair, such as `queues = 8` for
4 pairs. Linux uses one pair for each vCPU. Kiln serves the control queue of the card itself, so
`queues` does not include it, and the back end does not need to support one.

[Types and ranges of the fields](vm.schema.json#vhost_user) are in the reference. The guest finds
the devices after all others: a `block` device is `/dev/vdb` in a VM with one disk.

## Restarts of the back end

The VM keeps running when its back end exits. The requests of the guest wait, and Kiln tries to
connect every 100 ms. The guest continues as soon as a new back end listens on the same socket. This
allows an update of the back end under a running VM.

**A disk continues under load only with a record of its requests in flight**
(`VHOST_USER_PROTOCOL_F_INFLIGHT_SHMFD`). SPDK keeps one, and `qemu-storage-daemon` 10 does not.
Without the record, Kiln cannot tell which writes the old back end has executed. If requests are
outstanding, the device then reports an error to the guest instead of losing or repeating one.
Network cards do not need the record.

**End a back end that hangs before you start the next one.** Except for network cards, Kiln connects
to a new back end only after the old one has closed its connection. The old one could otherwise
complete a write late, and replace newer data of the guest.

**A back end that crashes can lose writes that the guest has not flushed**, if it keeps them in its
own memory. An example is the metadata of a qcow2 image in `qemu-storage-daemon`. The guest continues
without them, and its next flush succeeds. Kiln cannot detect this. After such a crash, stop the VM
and check the file systems of the disk, or use a back end that leaves all writes to the kernel of the
host.

A new back end must support the virtio features that the guest uses. Kiln logs the reason if it does
not, and continues to wait.

## Snapshots

| Type | Snapshot |
|---|---|
| `block`, `network`, `entropy` | yes |
| all others | if the back end can save its state (`VHOST_USER_PROTOCOL_F_DEVICE_STATE`), such as `virtiofsd`. Otherwise [KILN-E0516](errors.md#kiln-e0516) |

- **The guest runs while most of its memory is copied**, if the back end [logs its
  writes](#write-log). Otherwise the VM is paused until its memory is written.
- **A snapshot does not contain the data of the back end**, such as the content of the disk. Copy it
  while the VM is paused.
- **The state of a back end is part of the snapshot**, such as the files that the guest has open.
  The states of all back ends together can have up to 32 MiB, and the back ends have 10 s to save
  them.
- **A restore needs a back end** with the same device. It can listen on another socket:

```sh
kiln snapshot restore web --vhost-user vhost0=/run/copy.sock
```

- **A restore loads the whole memory** before the guest continues, also with `--load lazy`.

### Write log

The back end writes to the guest memory without notice to Kiln. The following therefore need a back
end that can log these writes, with the features `VHOST_F_LOG_ALL` and
`VHOST_USER_PROTOCOL_F_LOG_SHMFD`:

- snapshots while the guest runs;
- [incremental snapshots](snapshots.md#incremental-snapshots) (`memory.track_changes`);
- [`kiln reclaim`](memory.md#balloon);
- [migrations](migration.md), which also need a back end on the destination.

Back ends that use libvhost-user or DPDK usually support the log. Kiln requests it only while one of
these operations needs it, because it slows the back end down. With `memory.track_changes`, the log
is active from the first snapshot or restore on. A restart of the back end is then possible, but the
next incremental snapshot contains the whole memory. The same applies after a pmem device was added
or removed.

## Performance

Medians or ranges on a Pentium J5040, with an image in the page cache and `qemu-storage-daemon`:

| | Kiln's own disk | vhost-user |
|---|---:|---:|
| 4 KiB random reads, queue depth 1 | 44,100/s to 44,900/s | 24,600/s |
| 4 KiB random reads, queue depth 32 | 153,000/s to 166,000/s | 82,000/s to 103,000/s |
| Boot and immediate shutdown, 256 MiB | 153 ms | 220 ms |

## Limits

- **The spec is refused** if it combines a vhost-user device with `lifecycle.forkable`.
- **`memory.track_changes`, `kiln reclaim` and `kiln migrate`** need a back end with a [write
  log](#write-log).
- **A device can be added to a running VM** only if the VM was created with `lifecycle.hotplug` and
  [`memory.shared`](memory.md#shared-memory).
- **The back end can access only some [pmem devices](pmem.md)** of the VM: the writable ones, up to
  a total of 8 regions with the guest memory, of which there are at most 3. A transfer between
  another pmem device and a vhost-user device with direct I/O fails.
- **`memory.max` is not enforced against the back end.** The guest can let a back end write to
  [hotplug memory](memory.md#memory-hotplug) that is not plugged, and so use up to `memory.max` of
  the host. A control group of the VM and its back ends limits both.
- **The guest has slower memory.** It must be shared with the back end, so the host uses 4 KiB
  pages. With `memory.huge_pages = "reserved-2MiB"`, it uses [reserved huge pages](memory.md)
  instead.
- **Kiln sees no frames** of a `network` device. `reach`, the [metadata service](metadata.md) and
  published ports work only with Kiln's own network cards.
- **[Metrics](metrics.md) do not include these devices.** Use those of the back end.

## Security

**The back end can read and change the whole memory of the guest.** It has the same power over the
guest as Kiln itself, so run only back ends that you trust with it. Do not share one back end
between tenants unless it isolates its clients.

**The guest attacks the back end first**, not Kiln: the back end reads the queues and descriptors
that the guest writes. Confine it as strictly as a VM, for example with systemd's sandboxing
options. Give it a user of its own, and access only to its data and its socket.

**Create the socket of each back end in a directory of its own.** The process of a VM to which a
device was added has access to all sockets in the directory
([0249](decisions/0249-hotplug-of-vhost-user-devices.md)).

Kiln does not trust the back end with its own process. It validates every reply, limits every wait,
and does not reveal its address space ([threat model](threat-model.md#vhost-user-devices)).

In a [jail](jail.md#root-directory), let the back end create its socket in a directory below the
root of the jail. A bind mount of the socket itself would break when the back end restarts and
replaces the file.

## Internals

| Crate | Content |
|---|---|
| [`kiln-vhost-user`](../crates/kiln-vhost-user/README.md) | the front end: the messages to the back end, and the devices |

Decision records:

- [0139](decisions/0139-vhost-user-devices.md): vhost-user devices
- [0248](decisions/0248-queue-pairs-of-vhost-user-network-cards.md): queue pairs of vhost-user
  network cards
- [0249](decisions/0249-hotplug-of-vhost-user-devices.md): hotplug of vhost-user devices
- [0250](decisions/0250-write-log-of-vhost-user-back-ends.md): write log of vhost-user back ends
- [0251](decisions/0251-state-of-vhost-user-back-ends.md): state of vhost-user back ends
