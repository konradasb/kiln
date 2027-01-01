# Hotplug

vCPUs, disks, network cards, shared directories, vhost-user devices, pmem devices and PCI devices of
the host can be added to a running VM, and removed from it. The guest detects each change by itself,
without a rescan of the PCI bus. [Memory hotplug](memory.md#memory-hotplug) has its own guide.

```console
$ kiln run --detach --name web --set lifecycle.hotplug=true --set cpu.max=8 -f vm.toml
$ kiln device add web --disk data.img
disk1
$ kiln device rm web disk1
$ kiln resize web --cpus 8
```

## Configuration

The spec must contain these settings when the VM is created:

| Field | Allows |
|---|---|
| [`lifecycle.hotplug`](vm.schema.json#lifecycle) | adding and removing [disks, network cards, shared directories, pmem devices and PCI devices of the host](#devices) |
| `lifecycle.hotplug` and [`memory.shared`](memory.md#shared-memory) | also adding [vhost-user devices](#adding-a-vhost-user-device) |
| [`cpu.max`](vm.schema.json#cpu) | adding and removing [vCPUs](#vcpus), up to this number |
| [`memory.max`](vm.schema.json#memory) | adding and removing [memory](memory.md#memory-hotplug), up to this size |

## Devices

`kiln device add` prints the ID of each new device. A disk is visible in the guest 7.3 ms after the
start of the command, and a removal takes 46 ms (medians of 40 runs with an idle Linux 6.18 guest,
Intel Pentium J5040). [Decision 0136](decisions/0136-acpi-on-aarch64.md) contains the times on
aarch64.

### Requirements

- **The spec must have `lifecycle.hotplug = true`** when the VM is created. The option is off by
  default, because the process of the VM then needs [more system
  calls](../crates/kiln-confinement/README.md), and two idle processes for new
  [disks](decisions/0214-rings-from-another-process.md) and [shared
  directories](decisions/0237-hotplug-of-shared-directories.md).
- **The guest needs** `CONFIG_HOTPLUG_PCI` and `CONFIG_HOTPLUG_PCI_ACPI`, and on aarch64 also
  `CONFIG_EFI` and `CONFIG_ACPI_BUTTON`. The kernels of common distributions have all of them.

On aarch64, the option also selects ACPI tables instead of a device tree for the description of the
hardware ([decision 0136](decisions/0136-acpi-on-aarch64.md)).

A VM can have 31 PCI devices, including those that Kiln adds itself, such as the entropy device.

### Adding a disk

`--disk` takes a path, or the fields of a disk in the [spec](INTERFACE.md#the-spec):

```sh
kiln device add web --disk data.img
kiln device add web --disk id=data,path=base.img,overlay=web-data.overlay
kiln device add web --disk path=/dev/vg0/data,queues=2
```

- **The ID** is the serial number of the disk in the guest, which is a reliable way to find it:
  `/dev/disk/by-id/virtio-data`, or `/sys/block/*/serial` without udev.
- **Wait until the guest has booted.** Linux names disks in the order in which it finds them. A disk
  that is added during the boot can become `/dev/vda` in place of the root disk, and the boot fails.
  Alternatively, refer to the root file system by its UUID or label in an initramfs, not by the name
  of the disk.
- **An overlay** is created if it does not exist. A disk that is added again with its earlier
  overlay has its earlier content.
- **The guest has to mount the file system itself,** for example with
  `kiln exec web -- mount /dev/vdb /mnt`.
- **A disk can come from a [disk server](disks.md#disk-servers)**, for example with
  `--disk path=/run/disks.sock,read_only=true,server.image=debian-13`. The command connects to the
  server, and waits for its answer for up to `timeout_ms`. The process of the VM needs access to the
  socket too, for a new connection after a restart of the server. The path must not end in a
  symbolic link, which the VM does not follow for the new connection.
- **With [`direct_io`](disks.md#direct-io)**, the size of an image that the guest writes to must be
  a multiple of 4096 bytes. A client of the API must open all files of the disk with `O_DIRECT`.
- **`layers` are not supported,** so a disk of a forked child cannot be added to another VM.
- **`referenced_files` are not supported.** An [image in another format](disks.md#image-formats)
  must be a single file. `kiln disk convert` converts any other image to a raw one.

### Adding a network card

`--net` takes a tap device, or the fields of a network card. Without a value, Kiln creates a
network, which requires root:

```sh
kiln device add web --net tap1
kiln device add web --net backend=automatic,reach=github.com
kiln device add web --net ports=8080:80
```

- **The guest has to configure the address.** A DHCP client in the guest receives an address if the
  card is the first one on a network that Kiln creates. Otherwise, configure the address by hand,
  because a running kernel no longer reads the address in the kernel arguments.
- **On a network that Kiln creates,** the guest has the address 198.18.0.2/30, and its gateway and
  DNS server are at 198.18.0.1:

  ```console
  $ kiln exec web -- ip address add 198.18.0.2/30 dev eth0
  $ kiln exec web -- ip link set eth0 up
  $ kiln exec web -- ip route add default via 198.18.0.1
  ```

- **With [`vhost`](networks.md#vhost-net),** the client of the request opens `/dev/vhost-net`, and
  needs access to it: `kiln device add web --net tap=tap1,vhost=true`.

### Adding a shared directory

`--share` takes the path of a directory, or the fields of a [shared
directory](shared-directories.md):

```console
$ kiln device add web --share src
share0
$ kiln device add web --share path=/srv/models,tag=models,read_only=true
models
$ kiln exec web -- mount -t virtiofs models /mnt
```

- **The ID is the tag,** by which the guest mounts the directory.
- **The user of the command must be able to read the directory.** The process of the VM needs access
  to its path only for a restart or a restore.
- **Unmount the directory in the guest before you remove it.** The files on the host remain.

### Adding a vhost-user device

`--vhost-user` takes the fields of a [vhost-user device](vhost-user.md), which another process
implements, the *back end*. The guest memory must be shared with this process, so the VM needs a
second setting:

```console
$ kiln run --detach --name web --set lifecycle.hotplug=true --set memory.shared=true -f vm.toml
$ kiln device add web --vhost-user type=block,socket=/run/spdk/web/disk.sock
vhost0
```

- **The back end must already listen at the socket.** The command connects to it.
- **The VM connects again** after a restart of the back end, like with a device in the spec. The
  user of the VM process needs access to the socket for this, and the path must not end in a symbolic
  link.
- **Create the socket of each back end in a directory of its own.** The VM process receives access to
  all sockets in the directory ([threat model](threat-model.md#vms-without-a-jail)).
- **A slow back end can delay the removal.** A device whose back end does not stop within 100 ms
  stays in the spec until the next reboot or stop of the VM.
- **A VM with [`memory.shared`](memory.md#shared-memory)** cannot have `lifecycle.forkable`, and its
  memory is slower. With `memory.track_changes`, it accepts only back ends with a [write
  log](vhost-user.md#write-log).

### Adding a pmem device

`--pmem` takes the path of an image, or the fields of a [pmem device](pmem.md):

```console
$ kiln device add web --pmem tools.ext4
pmem0
$ kiln device add web --pmem id=models,path=models.ext4,read_only=true
models
$ kiln exec web -- mount -o ro,dax /dev/pmem1 /models
```

- **The guest names the devices itself,** in the order in which it finds them. The ID is not visible
  in the guest. After a removal, Linux can use the name again.
- **The user of the command must be able to open the image,** also for writing unless the device is
  `read_only`. The process of the VM needs access to its path only for a restart or a restore.
- **A forkable VM accepts only images with `read_only`,** as in its spec.
- **Unmount the file system in the guest before you remove the device.** The image is unlocked after
  the removal, as soon as no other user of it is left:
  - a transfer of a disk
  - a buffer in the image that the guest has given to a network card, until a frame has filled it
  - the back end of a vhost-user device, until it uses its new memory table
  - in a forked child that inherited the device, the VM process itself. The image stays locked for
    writers until the child ends

### Unsupported devices

The vsock device cannot be added to a running VM. Declare it in the spec.

### Adding a PCI device of the host

`--host-device` takes the PCI address of a device that is bound to `vfio-pci`, or the fields of a
device in the spec. [PCI passthrough](pci-passthrough.md) describes the preparation of the host:

```sh
kiln device add web --host-device 0000:01:00.0
```

- **The first device takes longer.** The host allocates the whole guest memory and keeps it in
  place, while the guest continues to run. The process of the VM answers no other request in the
  meantime. After the removal of the last device, the pages remain allocated, but the host can swap
  them again.
- **The process of the VM must be allowed to lock its memory** when it starts: `ulimit -l
  unlimited`. Root has no limit. A [jailed](jail.md#pci-devices-of-the-host) process needs a jail
  that was created with `--host-device` for any device.
- **The device needs MSI-X or MSI,** unless the VM was created with another device of the host. Only
  such a VM has interrupt lines for the pins of PCI devices.
- **All devices of an IOMMU group go to one VM.** Without iommufd, a second device of the same group
  cannot be added later, because the kernel opens a group only once.

### Removing a device

A removal is a request to the guest, which releases the device when its driver is ready.

1. Unmount the file systems of a disk, a shared directory and a pmem device in the guest first.
   Linux removes a mounted disk too, and later accesses to its file system fail.
2. Run `kiln device rm`. It waits for the guest for 10 s, or for `--timeout`. If the guest takes
   longer, the command fails with [KILN-E0908](errors.md#kiln-e0908), and the request stays in
   effect.
3. The files of a disk are complete and closed when the command returns. The disk stays in the spec
   until then, and the VM continues to answer requests. If the host cannot write to an overlay, for
   example because its storage is full, the overlay contains only the writes that the guest has
   flushed. The command then fails with [KILN-E0104](errors.md#kiln-e0104), although the VM no longer
   has the disk, and the field `lost_writes` of the VM contains the error. Unmounting a file system
   in the guest flushes its writes.

A guest that is still booting can miss the request. Repeat the command, which notifies the guest
again. A reboot or a stop of the VM completes the removal in any case. Kiln has no forced removal: a
driver that loses its device during a request can crash the guest.

A guest can also eject a device by itself. The events `disk-removed`, `network-removed`,
`share-removed`, `vhost-user-removed`, `pmem-removed` and `host-device-removed` report each removal,
whoever started it.

## vCPUs

```console
$ kiln run --detach --name ci --vsock cid=3 --cpus 2 --set cpu.max=8 -f vm.toml
$ kiln resize ci --cpus 8
$ kiln exec ci -- nproc
8
$ kiln resize ci --cpus 1
```

- **`cpu.max` is the maximum number of vCPUs.** The VM can have any number from 1 to `cpu.max`, also
  fewer than at boot. Without `cpu.max`, the number is fixed. `lifecycle.hotplug` is not necessary.
- **Linux has to bring an additional vCPU online** before it runs programs on it. The [guest
  agent](guest-agent.md) does this. Without the agent, use a udev rule:

  ```text
  SUBSYSTEM=="cpu", ACTION=="add", ATTR{online}="1"
  ```

- **A removal is a request to the guest.** Linux moves all programs away from the vCPU, and then
  releases it. `kiln resize` does not wait for this. `cpu.count` beside `state` in `kiln inspect` is
  the current number, and `spec.cpu.count` is the requested one. The event `vcpus-resized` reports
  that both are equal. Linux can refuse the removal, for example if `SCHED_DEADLINE` programs need
  the vCPU. In this case, repeat the command later.
- **The limit does not depend on the guest.** Kiln never runs a vCPU that the guest may not use.
- **A spare vCPU has a cost.** It adds 0.8 ms to the boot and uses 0.5 MiB of host memory (Linux
  6.18 guest, 30 and 64 spare vCPUs, Intel Pentium J5040). Do not set `cpu.max` higher than
  necessary.
- **The queues of disks and network cards do not change.** Set `queues` to the number of vCPUs for
  which the VM needs its full I/O performance.
- **The guest needs** `CONFIG_ACPI_HOTPLUG_CPU`, and on aarch64 also `CONFIG_EFI`. On aarch64,
  `cpu.max` selects ACPI tables instead of a device tree, like `lifecycle.hotplug`.
- **On aarch64, the guest needs Linux 6.11 or later.** Earlier kernels have no hotplug of vCPUs.
  Before 6.18.40, 7.1.5 and 7.2, Linux tries to start the spare vCPUs at boot. Kiln refuses this,
  and the kernel log contains `psci: failed to boot CPU2 (-22)` and a similar line for each of them.
  These errors have no effect ([decision 0197](decisions/0197-withheld-vcpus-on-aarch64.md)).
- **The aarch64 kernel of Amazon Linux 2023** does not have `CONFIG_ACPI_HOTPLUG_CPU`. After
  `kiln resize`, write `1` to the file `online` of each additional vCPU, such as
  `/sys/devices/system/cpu/cpu2/online`. The guest cannot release a vCPU.

An additional vCPU is online 48 ms after the start of `kiln resize`, and a vCPU is released after 36
ms. These are medians of 40 changes between 2 and 3 vCPUs of a Linux 6.18 guest on an Intel Pentium
J5040. A script in the guest polled `/sys` and brought the vCPU online, instead of the agent.

## Restarts, snapshots and forks

- **`kiln start`** gives the VM the devices and the number of vCPUs that `kiln` commands last
  requested, without the devices that the guest has released.
- **A snapshot** contains all devices of its point in time, and a restore needs their files. During
  a snapshot, Kiln refuses changes of the devices.
- **A forked child** has the devices and the vCPUs of its parent. Later changes affect only one of
  them.

## API

`PATCH /v1/vms/{vm}` with `{"cpu": {"count": 4}}` changes the number of vCPUs. `PUT` adds a device,
and `DELETE` requests its removal:

| Request | Body | Response |
|---|---|---|
| `PUT /v1/vms/{vm}/disks/{id}` | `AddDisk` | `Vm`, with status 201, or 200 if the VM has the same disk already |
| `PUT /v1/vms/{vm}/networks/{id}` | `AddNetwork` | the same |
| `PUT /v1/vms/{vm}/shares/{id}` | `AddShare` | the same |
| `PUT /v1/vms/{vm}/vhost-user/{id}` | `AddVhostUser` | the same |
| `PUT /v1/vms/{vm}/pmem/{id}` | `AddPmem` | the same |
| `PUT /v1/vms/{vm}/host-devices/{id}` | `AddHostDevice` | the same |
| `DELETE /v1/vms/{vm}/disks/{id}` | none | `Vm`, with status 202 |
| `DELETE /v1/vms/{vm}/networks/{id}` | none | the same |
| `DELETE /v1/vms/{vm}/shares/{id}` | none | the same |
| `DELETE /v1/vms/{vm}/vhost-user/{id}` | none | the same |
| `DELETE /v1/vms/{vm}/pmem/{id}` | none | the same |
| `DELETE /v1/vms/{vm}/host-devices/{id}` | none | the same |

The process of a VM cannot open files, so the client opens them and passes their descriptors with
the request ([file descriptors](INTERFACE.md#file-descriptors-in-place-of-paths)). `{"fd": 0}` is
the first of them:

```json
{
  "disk": { "path": "/images/base.img", "overlay": "/vms/web-data.overlay" },
  "image": { "fd": 0 },
  "overlay": { "writable": { "fd": 1 }, "readable": { "fd": 2 } }
}
```

- **The paths are absolute.** Kiln only records them in the spec.
- **`overlay`** has two descriptors of the same file. The second one is read-only, for a later fork.
- **For a disk with a `server`,** `image` is a connection to the server, and `server_directory` is
  the directory of its socket, open with `O_PATH`. It can also be open for reading, but a guest that
  takes over the process of the VM could then read the files in the directory. The client creates a
  non-blocking socket of type `SOCK_SEQPACKET`, connects, sends
  [`hello`](disk-server-protocol.md#from-kiln), and waits until the socket is readable. It must not
  read the answer. If no answer has arrived, the request fails immediately with
  [KILN-E0205](errors.md#kiln-e0205).
- **For a network card,** `device` is the tap device, `other_queues` has its other queues, and `mtu`
  is its MTU. If the card has `vhost`, the list `vhost` has an open file of `/dev/vhost-net` for
  each queue pair. Close them after the request, as for a [fork](forks.md#api).
- **For a shared directory,** `{id}` is the tag, and `directory` is the directory, open with
  `O_RDONLY | O_APPEND`. For a share with `read_only`, omit `O_APPEND`. The flag has no effect on a
  directory. It proves to the file server that the client permits writes, so that a guest cannot
  obtain more access. Other flags fail with [KILN-E0418](errors.md#kiln-e0418). The feature
  `share.hotplug` in `GET /v1/version` shows whether the process supports the request.
- **For a vhost-user device,** `connection` is a connection to the back end, and `directory` is the
  directory of its socket, open with `O_PATH` for the reason given above. The client creates a
  non-blocking socket of type `SOCK_STREAM`, connects, and sends nothing. Kiln waits up to 5 s for
  the back end during the request. The feature `vhost-user.hotplug` in `GET /v1/version` shows
  whether the process supports the request.
- **For a pmem device,** `image` is the image, open for reading and writing, or only for reading if
  the device is `read_only`. The feature `pmem.hotplug` in `GET /v1/version` shows whether the
  process supports the request.
- **For a PCI device of the host,** `device` is its file in `/dev/vfio/devices`, and `memory` is
  `/dev/iommu`. If the kernel has no iommufd, `device` is the file of the IOMMU group in
  `/dev/vfio`, `memory` is `/dev/vfio/vfio`, and `group` is the number of the group.
- **After `DELETE`,** the device remains in the spec of the VM until the guest has released it.
  Follow the [events](api.md#events), or repeat the request: status 404 with
  [KILN-E0313](errors.md#kiln-e0313) means that the device is gone.

The [SDKs](api.md#client-libraries) open the files themselves. In Python, for example:

```python
client.add_disk("web", kiln.DiskSpec(id="data", path="data.img"))
client.remove_disk("web", "data", timeout=10)
```

## Internals

| Crate | Content |
|---|---|
| [`kiln-pci`](../crates/kiln-pci/README.md) | the PCI bus and its slots |
| [`kiln-acpi`](../crates/kiln-acpi/README.md) | the ACPI tables, with the code that notifies the guest |
| [`kiln-vfio-files`](../crates/kiln-vfio-files/README.md) | the files of a PCI device of the host |

Decision records:

- [0135](decisions/0135-pci-hotplug.md): PCI hotplug
- [0136](decisions/0136-acpi-on-aarch64.md): ACPI on aarch64 for hotplug
- [0137](decisions/0137-vcpu-hotplug.md): vCPU hotplug
- [0197](decisions/0197-withheld-vcpus-on-aarch64.md): Withheld vCPUs on aarch64
- [0228](decisions/0228-hotplug-of-served-disks.md): Hotplug of disks with a disk server
- [0237](decisions/0237-hotplug-of-shared-directories.md): Hotplug of shared directories
- [0246](decisions/0246-hotplug-of-pmem-devices.md): Hotplug of pmem devices
- [0249](decisions/0249-hotplug-of-vhost-user-devices.md): Hotplug of vhost-user devices
- [0269](decisions/0269-lost-writes-of-removed-disks.md): Lost writes of removed disks
