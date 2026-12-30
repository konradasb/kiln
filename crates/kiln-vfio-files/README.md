# kiln-vfio-files

VFIO files of PCI devices of the host.

**Used by** `kiln-passthrough`, `kiln-vmm`, `kiln-sdk`, `kiln-command-line` · **Linux and macOS** ·
**no `unsafe`**

## The problem

A user names a PCI device by its address, such as `0000:01:00.0`. The kernel gives access to the
device through files whose names depend on numbers in sysfs, and on the interface of VFIO that the
kernel has. If a file is missing, the cause is usually an incomplete preparation of the host, which
the error of the kernel does not explain.

The crate is separate from the [passthrough](../kiln-passthrough/README.md) because clients of Kiln
open these files too. The process of a running VM can open no files, so the client that adds a
device opens the files and passes them on. The SDK can do that without a dependency on the device
model. It also builds on macOS, where no device is found.

## Background: the files of VFIO

**`vfio-pci`** is a driver of the host that does not use the device, but gives it to a process. The
device has to be bound to this driver first, which takes it away from the host.

**The IOMMU group** is the smallest set of devices that the IOMMU can isolate. The link
`iommu_group` in the directory of a device contains the number of its group. Without an active
IOMMU, there is no such link.

**VFIO has two interfaces:**

| | File of the device | File of the memory |
|---|---|---|
| Since Linux 6.6, if enabled | `/dev/vfio/devices/vfioN`, one for each device | `/dev/iommu` |
| Older | `/dev/vfio/GROUP`, one for each IOMMU group | `/dev/vfio/vfio` |

## How it works

`HostDeviceFiles::open` receives the addresses of all devices of a VM:

1. It checks that the device exists and is bound to a driver of VFIO.
2. It selects the newer interface if the kernel has it, and otherwise the older one.
3. It opens the files. The devices of a VM share the file of the memory. Devices of one group also
   share the file of the group, because the kernel allows only one open file for each group.

## How it fails

| Event | Result |
|---|---|
| The host has no device at the address | KILN-E0426 |
| The device is not bound to `vfio-pci` | KILN-E0427, with the commands to bind it |
| The host has no active IOMMU | KILN-E0427, with the settings to change |
| Another process has the device or its group | KILN-E0428 |
| The user has no permission for a file | KILN-E0428, with the path of the file |

## Compared with Firecracker and Cloud Hypervisor

This table describes Firecracker 1.19.0 and Cloud Hypervisor 55.0.

| | Kiln | Firecracker | Cloud Hypervisor |
|---|---|---|---|
| Name of a device | PCI address | PCI address | path in sysfs |
| Interfaces | both, the newer one first | groups only | both, by an option |
| A client can open the files | yes | no | with iommufd |

## Code map

| File | Contents |
|---|---|
| `files.rs` | finds and opens the files |
| `error.rs` | the errors, with their codes and fixes |

**Tests.** `cargo test -p kiln-vfio-files` uses a simulated sysfs. The tests with a real device are
in `crates/kiln-vmm/tests/linux_guests/host_devices.rs`.

**Decisions.** [0203](../../docs/decisions/0203-pci-passthrough.md) PCI passthrough.
