# Transition from Firecracker and Cloud Hypervisor

This page is for users of Firecracker or Cloud Hypervisor. It lists the equivalents of their
concepts, API requests and options, and describes how to use an existing kernel and root file
system. It refers to Firecracker 1.19.0 and Cloud Hypervisor 55.0.

Kiln has an interface of its own and does not accept requests or configuration files of the other
two ([decision 0013](decisions/0013-no-drop-in-compatibility.md)). A client therefore needs changes.
Other pages compare the [features](FEATURES.md), the [commands for six tasks](DX-COMPARISON.md) and
the [performance](BENCHMARKS.md).

## Main differences

- **One request creates and starts a VM.** The [spec](INTERFACE.md#the-spec) contains the complete
  configuration. There are no requests for individual devices before the boot.
- **The command line also manages background VMs.** `kiln ps`, `kiln logs` and `kiln stop` use the
  name of a VM. As with the other two, each VM is a process of its own, and there is no daemon.
- **All devices are on a PCI bus.** Kiln has no virtio-mmio transport.
- **An image can stay unchanged.** An [overlay](disks.md#overlays) receives the writes of a VM, so
  no copy of the image is needed.
- **A container image can be the root disk.** `kiln run IMAGE` downloads an
  [image from a registry](oci-images.md), converts it to a disk once, and starts its program with a
  kernel and an init process of Kiln.
- **The state of a VM is explicit.** A VM is `created`, `running`, `paused` or `stopped`, and an
  error has a [stable code](errors.md).
- **The jailer is a command,** [`kiln jail`](jail.md).

## Reuse of a guest

Kiln boots the same kernel formats: an uncompressed `vmlinux` and a `bzImage` on x86-64, and an
`Image` on aarch64. Raw disk images work without changes. The kernels 5.10, 6.1 and 6.18 and the
Ubuntu root file system that Firecracker publishes for its getting-started guide boot in Kiln to a
login shell (tested on x86-64 on 27 December 2026).

```sh
kiln run --kernel vmlinux --disk path=rootfs.ext4,temporary_overlay=/var/tmp
```

Check the following points if the guest does not boot or has no network:

| Point | Change |
|---|---|
| Kernel configuration | `CONFIG_PCI` and `CONFIG_VIRTIO_PCI` are required. The guest configurations in the repository of Firecracker 1.19.0 contain both |
| `pci=off` in the kernel arguments | Remove it. Many configurations for Firecracker contain it, and a guest with this argument finds no devices |
| `root=` and `console=` | Kiln adds [default arguments](INTERFACE.md#kernel-arguments) for the first disk and the serial port. `boot.extra_arguments` adds others |
| Console `hvc0` (Cloud Hypervisor) | Kiln has no virtio-console. Use the serial port, `ttyS0` |
| Name of the network card | With a tap device, systemd can rename `eth0` to a name such as `enp0s3`. Add `net.ifnames=0`, or change the configuration in the guest |
| Address of the network card | An address that the guest derives from its MAC address works as before: set `mac` for the network card |
| Firmware (Cloud Hypervisor) | Pass `CLOUDHV.fd` or `hypervisor-fw` with `--firmware` instead of `--kernel` ([UEFI firmware](firmware.md)). Only for x86-64 |
| `qcow2` image with a backing file | The image is read-only, and needs an overlay. Name the backing file in `referenced_files` ([image formats](disks.md#image-formats)) |

Snapshots of the other two cannot be restored. Start the guest once with Kiln and create a new
snapshot.

## Firecracker

### API requests

Before the boot, each of these resources is part of the spec. For a running VM, the second column
contains the request.

| Firecracker | Kiln |
|---|---|
| `PUT /boot-source` | `boot` |
| `PUT /machine-config` | `cpu` and `memory`. `smt` has no equivalent |
| `PUT /cpu-config` | [`cpu.profile`](cpu-profiles.md) |
| `PUT /drives/{id}` | `disks`, or `PUT /v1/vms/{vm}/disks/{id}` for hotplug |
| `PATCH /drives/{id}` | `PATCH /v1/vms/{vm}`, for the size and the rate limit |
| `PUT /pmem/{id}` | [`pmem`](pmem.md), or `PUT /v1/vms/{vm}/pmem/{id}` for hotplug |
| `PUT /network-interfaces/{id}` | `networks`, or `PUT /v1/vms/{vm}/networks/{id}` for hotplug |
| `PATCH /network-interfaces/{id}` | `PATCH /v1/vms/{vm}` |
| `DELETE /drives/{id}`, `DELETE /network-interfaces/{id}` | `DELETE /v1/vms/{vm}/disks/{id}`, `DELETE /v1/vms/{vm}/networks/{id}` |
| `PUT /vsock` | [`vsock`](vsock.md) |
| `PUT /balloon`, `PATCH /balloon` | `balloon`, and `balloon.size` in `PATCH /v1/vms/{vm}` |
| `GET /balloon/statistics` | `GET /v1/vms/{vm}/balloon` |
| `PATCH /balloon/hinting/start` | `POST /v1/vms/{vm}/balloon/reclaim` |
| `PUT /hotplug/memory`, `PATCH /hotplug/memory` | `memory.max`, and `memory.size` in `PATCH /v1/vms/{vm}` |
| `PUT /mmds`, `PUT /mmds/config` | [`metadata`](metadata.md). `PATCH /v1/vms/{vm}` replaces the document |
| `PUT /entropy` | not needed: every VM has an entropy device |
| `PUT /serial` | [`serial`](console.md) |
| `PUT /logger` | `--log` and `--log-format`, on standard error |
| `PUT /metrics` | `GET /v1/metrics`, in the [Prometheus format](metrics.md) |
| `PUT /actions` with `InstanceStart` | `start: true` in `POST /v1/vms`, or `POST /v1/vms/{vm}/start` |
| `PUT /actions` with `SendCtrlAltDel` | `POST /v1/vms/{vm}/shutdown`, which presses the ACPI power button |
| `PATCH /vm` | `POST /v1/vms/{vm}/pause` and `POST /v1/vms/{vm}/resume` |
| `PUT /snapshot/create` | [`POST /v1/vms/{vm}/snapshots`](snapshots.md#api). The VM need not be paused first |
| `PUT /snapshot/load` | `POST /v1/vms` with `snapshot` |
| `GET /vm/config`, `GET /` | `GET /v1/vms/{vm}` |
| `PUT /device-passthrough/{id}` | [`host_devices`](pci-passthrough.md) |

### Concepts

| Firecracker | Kiln |
|---|---|
| `firecracker --config-file vm.json` | `kiln run -f vm.toml`. The file can also be JSON |
| `firecracker --api-sock PATH` | `kiln serve --socket PATH` |
| `jailer` | [`kiln jail`](#jailer) |
| `network_overrides`, `drive_overrides`, `vsock_override` | [`overrides`](snapshots.md#changed-resources), for every resource of the host |
| `mem_backend` with the type `Uffd` | a [memory server](memory-server-protocol.md), with a versioned protocol and a library for Go |
| `snapshot_type: Diff` | [incremental snapshots](snapshots.md#incremental-snapshots), with `kiln snapshot merge` in place of `snapshot-editor` |
| CPU templates | [CPU profiles](cpu-profiles.md) with levels such as `x86-64-v3` |
| `rate_limiter` with `size` and `refill_time` | [`rate_limit`](#rate-limits), per second |

### Jailer

| `jailer` | `kiln jail` |
|---|---|
| `--id`, `--chroot-base-dir` | `--root`, the complete path of the root directory |
| `--exec-file` | none, because `kiln jail` becomes the VM process |
| `--uid`, `--gid` | `--user UID:GID` |
| `--cgroup`, `--parent-cgroup` | `--cgroup PATH` and `--cgroup-limit FILE=VALUE`, only for cgroup v2 |
| `--netns` | `--network-namespace` |
| `--resource-limit` | `--open-files` and `--file-size` |
| `--new-pid-ns` | none. `/proc` in the jail shows only the VM process |

As with the jailer, [the caller places the files](jail.md#root-directory) of the VM in the root
directory. A client can also open the files outside the jail and
[pass the descriptors](INTERFACE.md#file-descriptors-in-place-of-paths).

## Cloud Hypervisor

### Options

| Cloud Hypervisor | Kiln |
|---|---|
| `--kernel`, `--initramfs` | the same options |
| `--cmdline` | `--extra-arguments`, in addition to the [default arguments](INTERFACE.md#kernel-arguments) |
| `--cpus boot=2,max=8` | `--cpus 2 --set cpu.max=8` |
| `--memory size=1G,hotplug_method=virtio-mem,hotplug_size=3G` | `--memory 1GiB --set memory.max=4GiB` |
| `--disk path=root.img,image_type=raw` | `--disk root.img`. The default format is `raw` |
| `--disk path=root.img,direct=on` | `--disk path=root.img,direct_io=true` ([direct I/O](disks.md#direct-io)) |
| `--net tap=tap0` | `--net tap0` |
| `--fs tag=share,socket=…` with `virtiofsd` | [`shares`](shared-directories.md). Kiln serves the directory itself |
| `--vsock cid=3,socket=vm.vsock` | `--vsock cid=3,socket=vm.vsock` |
| `--balloon size=0,free_page_reporting=on` | `--set balloon.free_page_reporting=true` |
| `--generic-vhost-user`, `--disk vhost_user=on` | [`vhost_user`](vhost-user.md), and `memory.shared` to add one to a running VM |
| `--serial file=vm.log` | `serial` with `output = "file"` and `path` |
| `--rate-limit-group` | [`rate_limits`](disks.md#rate-limits) |
| `--landlock` | not needed: Landlock is always on, without rules |
| `--api-socket PATH` | `kiln serve --socket PATH` |
| `--restore source_url=file:///snapshots/web` | `kiln snapshot restore /snapshots/web` |
| `memory_restore_mode=ondemand` | the default. `--load eager` reads all memory first |

### Commands of `ch-remote`

| `ch-remote` | Kiln |
|---|---|
| `info` | `kiln inspect VM` |
| `pause`, `resume` | `kiln pause VM`, `kiln resume VM` |
| `shutdown`, `delete` | `kiln stop --force VM`, `kiln rm VM` |
| `power-button` | `kiln stop VM`, which waits for the guest |
| `resize --cpus 4`, `resize --memory 2G` | `kiln resize VM --cpus 4`, `kiln resize VM --memory 2GiB` |
| `resize-disk` | `kiln resize VM --disk disk0=20GiB` |
| `add-disk`, `add-net` | `kiln device add VM --disk …`, `kiln device add VM --net …` |
| `remove-device` | `kiln device rm VM ID` |
| `snapshot file:///snapshots/web` | `kiln snapshot create VM /snapshots/web`. The VM need not be paused first |
| `coredump` | [`kiln dump`](crash-dumps.md) |
| `send-migration`, `receive-migration` | [`kiln migrate`](migration.md) and `kiln serve --detach` |

## Behaviour that differs

### Rate limits

The other two describe a limit as a bucket with `size` tokens that is refilled in `refill_time`
milliseconds. Kiln takes the resulting rate per second. A bucket of 10 MiB with a `refill_time` of
100 ms becomes:

```toml
rate_limit = { bandwidth = "100MiB" }
```

`bandwidth_burst` and `operations_burst` set the amount that is available at once after a period
below the limit.

### vsock

The [protocol on the Unix socket](vsock.md#connections-to-the-guest) uses different messages, so a
client that sends `CONNECT` must change:

| | Firecracker and Cloud Hypervisor | Kiln |
|---|---|---|
| Request | `CONNECT 1024` | `connect 1024` |
| Response | `OK` and a port of the host | `connected`, or `refused` and the reason |
| Connections from the guest | the socket `PATH_5000` for port 5000 | the socket that `vsock.host_ports` contains for port 5000. Other ports are refused |

### Metadata

- The address is always 169.254.169.254, and a request always needs a token, as with `V2` of MMDS.
- An update replaces the whole document. There is no equivalent of `PATCH /mmds`.

### Snapshots

- **The guest continues during a snapshot.** Kiln copies the memory while the guest runs, and pauses
  it only for the last pages.
- **A snapshot contains the overlays of the disks.** Images without an overlay are not copied, as
  with the other two.
- **The clock of the guest is correct** after a restore. `--clock continue` disables this.

### End of a VM

A VM that was started with `kiln run --detach` remains in the list after the guest has shut down, so
that its logs can be read. `kiln rm` removes it.

If the guest reboots, the VM stops, as with Firecracker. With `lifecycle.on_reboot = "restart"`, the
guest boots again in the same VM, as with Cloud Hypervisor.

## Features without an equivalent

Kiln lacks the following features, which one or both of the other two have:

- vfio-user and vDPA
- Windows guests, and UEFI firmware for aarch64 guests
- a virtual IOMMU, a TPM, a watchdog and virtio-console
- confidential VMs with SEV-SNP
- NUMA topologies for guests
- hosts with Microsoft Hypervisor, or with riscv64 processors

The [feature comparison](FEATURES.md) states which of them are planned.
