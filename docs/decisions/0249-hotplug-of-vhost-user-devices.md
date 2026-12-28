# 0249: Hotplug of vhost-user devices

**Context.** Clients can add disks, network cards, shared directories, pmem devices and PCI devices
of the host to a running VM with `lifecycle.hotplug` ([0135](0135-pci-hotplug.md)), but no
[vhost-user devices](0139-vhost-user-devices.md). Three properties of these devices prevented it:

- The back end maps the guest memory, which is private in a VM without such a device.
- The guest memory can change while a back end uses it, with [memory
  hotplug](0084-memory-that-grows.md) and [added pmem devices](0246-hotplug-of-pmem-devices.md).
- The front end connects to the socket of the back end, and the filter of a VM with hotplug does not
  allow `connect`.

**Choice.** The spec decides at the start of the VM whether its memory can be shared. The client
establishes the first connection to the back end, and the [ring
server](0214-rings-from-another-process.md) establishes the later ones.

*Shared memory*

- **`memory.shared = true` in the spec** puts the guest memory in a shared, sealed memfd from the
  start. The memory of a VM with `vhost_user` devices in its spec is always shared.
- **Without shared memory, a request to add a device fails** with
  [KILN-E0312](../errors.md#kiln-e0312). The message names the field.
- **The default remains private memory,** because shared memory slows down the guest
  ([0028](0028-private-guest-memory.md)). Kiln refuses the field together with
  `lifecycle.forkable` and `memory.track_changes`, like the devices themselves.

*Changes of the guest memory*

- **Each back end receives a complete new memory table** after a change. A back end replaces its
  table while it serves the queues.
- **The table contains the whole range for hotplug memory** from the start. Memory hotplug therefore
  sends nothing.
- **The table contains the images of writable pmem devices,** as long as it has at most 8 regions,
  the minimum that the protocol guarantees. An image that is open only for reading is missing,
  because a back end maps every region for writing.
- **The VM process waits up to 5 s for all back ends together.** It adds an image to the tables
  before the guest detects the pmem device, and removes it after the guest has released the device.
  A lost back end is not waited for. The next one receives the newest table with the handshake.

*Addition*

1. The client connects to the back end, opens the directory of the socket with `O_PATH`, and sends
   both files with the request `AddVhostUser`.
2. The VM process performs the handshake, which reads the features and the configuration of the
   device. The guest runs in the meantime. The time limit for the whole handshake is 5 s.
3. The VM process creates the device, pauses the vCPUs, and connects the device to a PCI slot.

*Reconnection*

After the loss of the back end, the ring server connects to the socket by its name in the passed
directory, as for the [disk server of an added disk](0228-hotplug-of-served-disks.md). Most back
ends have sockets of the type `SOCK_STREAM`, and those of disk servers have `SOCK_SEQPACKET`. The
ring server connects to `SOCK_STREAM` sockets only in a VM with hotplug and shared memory, so the
attack surface of all other VMs is unchanged.

*Removal*

The guest releases the device, and the VM process stops the queues and removes the device while the
vCPUs are paused. After the pause, the VM process closes the connection.

**Limits.**

- *A guest that takes over the VM process reaches all stream sockets in the directory of the back
  end.* The ring server cannot know which name is legitimate. The socket of each back end should
  have a directory of its own.
- *A back end that does not stop the queues within 100 ms delays the removal.* The device then stays
  in the spec, and the next reboot or stop of the VM removes it.
- *`memory.max` is not enforced against a back end.* It maps the whole range for hotplug memory. The
  guest can let the back end write to blocks that are not plugged, and the host allocates pages for
  them.
- *A vhost-user device cannot be added over a network,* because the client passes open files.

**Rejected.**

- *`ADD_MEM_REG` and `REM_MEM_REG`.* These messages transfer one region instead of the table. They
  need a second code path, because a back end may lack `CONFIGURE_MEM_SLOTS`. The table has at most 8
  regions, and changes only with a pmem device.
- *Shared memory for each VM with hotplug.* It would slow down all of them for a feature that few
  use.
- *Conversion of private memory to shared memory at the first device.* The VM would have to be
  paused for a copy of its whole memory.
- *A connection by the VM process,* with `connect` in the filter of its control thread. Seccomp
  cannot restrict the path, so a guest that takes over the process could connect to every socket of
  the user.
- *A handshake by the client.* Each SDK would need an implementation of the protocol, and the VM
  process would have to trust the reported features.
