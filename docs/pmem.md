# pmem devices

A pmem device maps an image into the memory of the guest (virtio-pmem). The guest then reads the
page cache of the host directly, instead of copying the image to a page cache of its own.

Use a pmem device for data that many VMs read, such as a root file system or a machine learning
model. Use a [disk](disks.md) for data that belongs to one VM, or that needs an overlay.

```toml
[[pmem]]
path = "models.ext4"
read_only = true
```

The same device on the command line, and its use in the guest:

```sh
kiln run -f vm.toml --pmem path=models.ext4,read_only=true

# In the guest:
mount -o ro,dax /dev/pmem0 /models
```

**Mount the file system with `dax`.** A process that maps a file then accesses the pages of the
host. Without this option, the guest keeps a copy of its own, and a pmem device saves no memory.

## Configuration

| Field | Content |
|---|---|
| `path` | The raw image or block device. A [file descriptor](INTERFACE.md#file-descriptors-in-place-of-paths) is possible |
| `read_only` | Whether the guest can only read. The default is `false` |
| `id` | The name of the device for commands and messages. The default is `pmem0` for the first device |
| `rate_limit` | Only `operations` and `operations_burst`: the number of syncs per second. It can [change while the VM runs](#rate-limit-and-metrics) |

[Types and ranges of the fields](vm.schema.json#pmem) are in the reference. A VM can have 8 pmem
devices. The guest finds them as `/dev/pmem0`, `/dev/pmem1` and so on.

If the spec has `lifecycle.hotplug = true`, `kiln device add` and `kiln device rm` [add and remove
pmem devices](hotplug.md#adding-a-pmem-device) while the VM runs.

## Requirements

DAX requires:

- **A file system with DAX support and blocks of 4 KiB**, such as ext4 or XFS. `mkfs.ext4` chooses
  smaller blocks for an image below 512 MiB, unless it has the option `-b 4096`.
- **A guest kernel** with `CONFIG_VIRTIO_PMEM`, `CONFIG_BLK_DEV_PMEM` and `CONFIG_FS_DAX`. An
  aarch64 kernel also needs `CONFIG_ARM64_PMEM`.
- **On aarch64, a guest kernel without a bug of Linux 6.15 to 7.2.** These kernels crash when a
  process maps a file with DAX. Use another version, or apply [the
  fix](../guest/kernel/patches/dax-empty-entry.patch), as the guest kernel of Kiln does.

## Shared and writable images

| | `read_only = true` | `read_only = false` |
|---|---|---|
| VMs per image | any number | one |
| Writes of the guest | [never change the image](#writes-to-a-read-only-image) | go to the image |
| Size of the image | any. The guest reads zeros up to the next multiple of 2 MiB | a multiple of 2 MiB ([KILN-E0422](errors.md#kiln-e0422)) |
| [Forks](forks.md) | the children use the same image | refused |

- **A write is durable after a flush**, as on a disk. `fsync` in the guest syncs the image on the
  host. A failed flush means [lost data](disks.md#failures).
- **Kiln locks the image**, as it does for a [disk](disks.md#behaviour).

### Writes to a read-only image

Mount a file system on a read-only device with `ro`. Linux does not know that the device is
read-only, because virtio-pmem has no such property. If the guest writes to it nevertheless, the
image does not change:

- **On x86-64**, the write has no effect, and the guest receives no error. KVM cannot emulate some
  instructions, such as many of those with AVX registers. Linux ends a process that writes with such
  an instruction (`SIGILL`). If the kernel uses one, the VM ends.
- **On aarch64**, the result depends on the instruction. A store of one general-purpose register has
  no effect. All others, such as those of `memcpy`, cause an external abort. Linux sends `SIGBUS` to
  a process that causes one, and logs an error if the kernel does (`synchronous external abort`). On
  hosts with a kernel before Linux 5.5, the VM ends instead.

## Rate limit and metrics

`rate_limit` limits the syncs of the image. A program of the guest that calls `fsync` waits for the
next sync. One sync answers all flushes that are waiting. A new limit applies at once, also to
waiting flushes, and an empty limit removes it:

```sh
kiln update web --set pmem.pmem0.rate_limit.operations=100
kiln update web --set 'pmem.pmem0.rate_limit={}'
```

`kiln_pmem_syncs_total` counts the syncs, and `kiln_pmem_throttled_seconds_total` shows how long the
limit held flushes back ([metrics](metrics.md#metric-reference)).

## Root file system

A VM without disks and without an initramfs boots from its first pmem device. Kiln then adds
`root=/dev/pmem0` with `ro` or `rw` to the kernel arguments. For a root file system with DAX, add
the mount option:

```sh
kiln run --kernel vmlinux --pmem path=rootfs.ext4,read_only=true \
  --extra-arguments rootflags=dax
```

## Snapshots

A [snapshot](snapshots.md) does not contain the image. The writes of the guest to the image are on
the storage of the host when the snapshot is complete. The restored guest needs an image with the
same size and contents, which can have another path:

```sh
kiln snapshot restore web --pmem pmem0=models-copy.ext4
```

Copy a writable image while the VM is paused. A guest that continues with a newer image damages its
file system.

## Performance

The first table shows the memory of VMs that have each read the same 256 MiB file from a shared
image, on a Pentium J5040 with guests of 1 vCPU and 512 MiB. The memory is the sum of the
proportional set sizes (PSS) of the VM processes:

| | Disk | pmem without DAX | pmem with DAX |
|---|---:|---:|---:|
| 1 VM | 334 MiB, and 256 MiB in the page cache of the host | 592 MiB | 344 MiB |
| 4 VMs | 1,290 MiB, and 256 MiB in the page cache of the host | 1,582 MiB | 590 MiB |

The second table shows random reads of 4 KiB with fio at queue depth 1, in a guest with 768 MiB. The
file is in the page cache of the host, but not in that of the guest. The values are medians of 5
runs:

| | Disk | pmem without DAX | pmem with DAX |
|---|---:|---:|---:|
| `read`, first access after the boot | 38,000/s | 70,000/s | 111,000/s |
| `read`, later accesses | 38,000/s | 140,000/s | 388,000/s |
| Mapped file, first access after the boot | 33,000/s | 57,000/s | 93,000/s |
| Mapped file, later accesses | 34,000/s | 91,000/s | 184,000/s |

**The guest kernel needs memory for the device**: 64 bytes for each page of 4 KiB, which is 1.6% of
the size of the image. A device of 8 GiB therefore takes 128 MiB from the guest.

## Limits

- **Do not truncate or overwrite an image that a VM uses.** If an image becomes smaller, the VM ends
  within about 5 s with [KILN-E0517](errors.md#kiln-e0517). On a network file system or FUSE, the
  guest can hang instead. `cp` to an existing file overwrites it.
- **`rate_limit` applies to syncs only.** Kiln does not see the reads and writes. Limit them with
  `io.max` in the cgroup of the VM.
- **The back end of a [vhost-user device](vhost-user.md) cannot access read-only pmem devices.** A
  transfer between the two with direct I/O fails. The number of the others is
  [limited](vhost-user.md#limits).
- **VMs that share an image can learn which parts of it the others read**
  ([threat model](threat-model.md#side-channels)). Give each tenant its own copy.

## Internals

| Crate | Content |
|---|---|
| [`kiln-pmem`](../crates/kiln-pmem/README.md) | the virtio-pmem device |

Decision records:

- [0140](decisions/0140-virtio-pmem.md): virtio-pmem
- [0246](decisions/0246-hotplug-of-pmem-devices.md): Hotplug of pmem devices
