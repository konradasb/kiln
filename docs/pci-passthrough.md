# PCI passthrough

A VM can use a PCI device of the host directly, such as an NVMe disk, a network card or a virtual
function of one. The guest controls the device with its own driver, and the device reads and writes
the guest memory without the host. The host cannot use the device at the same time.

Kiln's own [disks](disks.md) and [network cards](networks.md) need no special hardware, and support
snapshots, forks and live migration. Use passthrough for functions or speed that only the hardware
itself has.

After the [preparation of the host](#preparation-of-the-host), start a VM with the address of the
device:

```sh
kiln run -f vm.toml --host-device 0000:01:00.0
```

In the spec, the same device is:

```toml
[[host_devices]]
address = "0000:01:00.0"
```

## Configuration

| Field | Content |
|---|---|
| `address` | The PCI address on the host. `lspci -D` lists the addresses. `01:00.0` is short for `0000:01:00.0` |
| `id` | The name of the device for commands and messages. The default is `host0` for the first device |

A VM can have up to 16 devices of the host. The guest finds them on its PCI bus, after the devices
of Kiln. The kernel of the guest needs a driver for each device, such as `CONFIG_BLK_DEV_NVME`.

## Preparation of the host

**1. Enable the IOMMU.** It restricts each device to the memory of its VM. Enable VT-d (Intel) or
AMD-Vi in the firmware settings. On Intel hosts, some distributions also need the kernel argument
`intel_iommu=on`. The IOMMU is active if this directory has entries:

```sh
ls /sys/kernel/iommu_groups
```

**2. Check the group of the device.** The IOMMU cannot isolate the devices of one group from each
other. If the group has several devices, bind all of them to `vfio-pci`. Bridges do not count.

```sh
ls /sys/bus/pci/devices/0000:01:00.0/iommu_group/devices
```

**3. Bind the device to `vfio-pci`.** The host loses the device: do not do this with the network
card or the disk that the host needs.

```sh
modprobe vfio-pci
cd /sys/bus/pci/devices/0000:01:00.0
echo vfio-pci > driver_override
echo 0000:01:00.0 > driver/unbind
echo 0000:01:00.0 > /sys/bus/pci/drivers_probe
```

These commands apply until the next reboot of the host. `driverctl set-override 0000:01:00.0
vfio-pci` makes the change permanent, on distributions with `driverctl`.

**4. Permit the access,** if Kiln does not run as root:

- **The device files.** The user needs read and write access to the files in `/dev/vfio`, and to
  `/dev/iommu` if it exists. `ls -l /dev/vfio` shows the file of each group.
- **Locked memory.** The host kernel keeps the whole guest memory in place. The limit has to be
  larger than the memory of the VM: `ulimit -l unlimited`, or `LimitMEMLOCK=infinity` in a systemd
  unit.

If a step is missing, `kiln run` names it, and prints the commands
([KILN-E0427](errors.md#kiln-e0427)).

**To return the device to the host,** clear the override and probe the drivers again:

```sh
echo > /sys/bus/pci/devices/0000:01:00.0/driver_override
echo 0000:01:00.0 > /sys/bus/pci/devices/0000:01:00.0/driver/unbind
echo 0000:01:00.0 > /sys/bus/pci/drivers_probe
```

## Virtual functions

A device with SR-IOV can divide itself into virtual functions, which several VMs use at the same
time. Create them on the host, bind each to `vfio-pci`, and pass it to a VM by its own address:

```sh
echo 4 > /sys/bus/pci/devices/0000:01:00.0/sriov_numvfs
```

The driver of the physical function on the host sets the MAC address and the VLAN of a virtual
function: `ip link set enp1s0 vf 0 mac 06:00:00:00:00:01`.

## Changes of a running VM

A VM with `lifecycle.hotplug = true` can receive a device while it runs, and return it to the host:

```console
$ kiln device add web --host-device 0000:01:00.0
host0
$ kiln device rm web host0
```

The host can use the device again when the second command returns, for example for another VM. The
[hotplug guide](hotplug.md#adding-a-pci-device-of-the-host) describes the requirements and the API.
A VM that lost its last device supports snapshots again.

## Reboots

A guest can reboot with its devices. Kiln resets each device, and gives it access to the memory of
the new guest only when this guest starts. A device without a function reset keeps its state, but
cannot access memory until the driver of the new guest permits it.

## Performance

A device reaches the guest without a thread of the host: accesses to its registers cause no VM exit,
and KVM converts its interrupts. Kiln has no part in the data path.

## Limits

- **No snapshots, forks or live migration.** Kiln can neither read the state of the device, nor see
  its writes to the guest memory ([KILN-E0516](errors.md#kiln-e0516)).
- **The spec is refused** if it combines a device with `lifecycle.forkable`, `balloon` or
  `memory.track_changes`. [Memory hotplug](memory.md#memory-hotplug) works.
- **The host allocates the whole guest memory** when the VM starts, and does not get it back until
  the VM ends.
- **An added device needs MSI-X or MSI** if the VM was created without a device of the host.
  [Hotplug](hotplug.md#adding-a-pci-device-of-the-host) lists the other requirements.
- **MSI has one message.** MSI-X has as many as the device. Interrupts over a pin (INTx) work on
  x86-64, and cause one VM exit each. On aarch64, the device needs MSI-X or MSI.
- **The guest does not see I/O ports** of the device, its expansion ROM, and capabilities that the
  guest could not use, such as SR-IOV.
- **32-bit BARs must fit** into 480 MiB of the address space of the guest. 64-bit BARs, such as those
  of GPUs, are above the RAM. The space there depends on the physical address size of the processor:
  256 GiB with 39 bits, and 4 TiB with 43 bits or more. A guest with much memory has less.
- **A VM with [UEFI firmware](firmware.md)** has only the 480 MiB, also for 64-bit BARs, if it has
  `memory.max`, a pmem device or `lifecycle.hotplug`. The firmware would otherwise assign the
  addresses of this memory to BARs.
- **Tested devices:** NVMe disks and a network card, on hosts with Intel and AMD processors. No GPU,
  virtual function or aarch64 host has been tested.
- **Devices access the registers of each other** if the VM has several. With iommufd, this requires
  Linux 6.19. If the kernel refuses it, the devices work, and the log contains a message.
- **Devices cannot access a [pmem device](pmem.md)** of the VM.
- **A [jailed](jail.md#pci-devices-of-the-host) VM process** can use only the devices that
  `kiln jail --host-device` names.

## Security

The IOMMU restricts the device to the memory of its VM. Passthrough still trusts more components
than the devices of Kiln do ([threat model](threat-model.md#pci-devices-of-the-host)):

- **The guest controls real hardware.** It may be able to replace the firmware of the device, which
  then stays there for the next user. Do not pass a physical device to one tenant after another,
  unless you can verify its firmware. A virtual function usually has no access to it.
- **The data on a disk remains.** Erase an NVMe disk before another tenant uses it, for example with
  `nvme format --ses=1`.
- **The guest reaches the network of a network card without Kiln.** `reach` and rate limits do not
  apply. Restrict the port on the switch, or on the physical function.
- **Interrupt remapping is required.** Without it, a device could send any interrupt to the host.
  The host kernel refuses the device by default. Do not set `allow_unsafe_interrupts`.

## Internals

| Crate | Content |
|---|---|
| [`kiln-passthrough`](../crates/kiln-passthrough/README.md) | the interface to VFIO, the configuration space of the device, and its interrupts |
| [`kiln-vfio-files`](../crates/kiln-vfio-files/README.md) | the files of a device in `/dev`, for the VM process and for clients |

Decision records:

- [0203](decisions/0203-pci-passthrough.md): PCI passthrough
- [0204](decisions/0204-interrupt-pins.md): interrupt pins
- [0252](decisions/0252-large-bars-with-uefi-firmware.md): large BARs with UEFI firmware
