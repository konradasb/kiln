# 0135: PCI hotplug

**Context.** A client must be able to add disks and network cards to a running VM, and to remove
them. The guest must react by itself, without a rescan of the PCI bus. Linux supports two
mechanisms, and the other VMMs use one each:

- Firecracker 1.19 uses the native hotplug of PCI Express. Each hotplugged device needs a root port,
  which the user reserves before the boot. Its documentation gives more than 120 ms until a device
  appears, and 5 s for a removal, because the protocol emulates a person who presses a button.
- Cloud Hypervisor 55.0 uses ACPI. Each slot of the bus is a device in the ACPI namespace, and an
  interrupt makes the guest run ACPI code that notifies the PCI driver.

**Choice.** ACPI on x86-64, as an option of the VM.

- **`lifecycle.hotplug = true` in the spec enables hotplug.** The option is off by default for two
  reasons. The 31 slots add 31 lines to the kernel log, and the process of the VM needs more system
  calls. A restore cannot change the option, because the guest reads the slots at its boot.
- **A register block at I/O port 0x610 reports the events** (`SlotController` in `kiln-devices`). It
  has a bitmap of new devices, a bitmap of requested removals and an eject register. A read of a
  bitmap clears it. The interrupt is pin 7 of the I/O APIC.
- **Devices change only while the vCPUs are paused.** The guest never sees a partly connected
  device. The device is created before the pause, and the last writes to the overlay of a removed
  disk follow after it.
- **A removal is a request.** The guest releases the device when its driver is ready, which can take
  arbitrarily long. A repeated request notifies the guest again. A reboot or a stop completes the
  removal.
- **The guest can also eject a disk or a network card without a request.** The spec of the VM then
  loses the device, as after a request. The VM keeps any other ejected device until its end.
- **Snapshots contain the pending events and the slot of each device.** During a snapshot, Kiln
  refuses new requests and postpones ejections.
- **The API has one resource per device:** `PUT` and `DELETE` on `/v1/vms/{vm}/disks/{id}` and
  `/networks/{id}`. A repeated `PUT` with the same spec succeeds. `DELETE` returns before the guest
  has released the device, because no client should have to hold a connection for an unlimited time.
  An event reports the removal.
- **The client opens the files of a new device,** as for a fork. The process of the VM is confined
  and cannot open files. A new kind of thread, `HotplugControl`, may create threads and `io_uring`
  instances in addition to the permissions of a control thread and of a worker.

**Evidence.** Boot time of a guest with 256 MiB of memory from the start of `kiln run` to the
power-off, on an Intel Pentium J5040 server (Linux 6.12), as medians of 60 interleaved runs:

| Slots in the namespace | Quiet console | Kernel log on the serial console |
|---:|---:|---:|
| 0 | 143.8 ms | 356.4 ms |
| 8 | 144.0 ms | 364.0 ms |
| 31 | 144.1 ms | 380.0 ms |

The difference on a quiet console is within the noise.

Latency of `kiln device` with an idle guest (Linux 6.18, 2 vCPUs) on the same host, as medians of 40
runs, with the 10th and 90th percentiles:

| Measurement from the start of the command | Median | 10th to 90th percentile |
|---|---:|---:|
| `kiln device add` returns | 3.7 ms | 3.3 to 4.6 ms |
| A program in the guest finds the disk | 7.3 ms | 5.6 to 12.3 ms |
| `kiln device rm` returns, after the guest has released the disk | 46.2 ms | 45.5 to 51.4 ms |

Firecracker's documentation states a little more than 120 ms until a device appears.

**Rejected.**

- *Hotplug in every VM.* A production guest boots with a quiet console, so the slots cost almost
  nothing there. But every VM would have the wider seccomp filter, including the majority that never
  change their devices.
- *Reserved root ports on x86-64.* The user would have to choose their number in advance, and each
  would take a slot of the bus.
- *A forced removal.* A driver that loses its device during a request can crash the guest. A client
  that must release the files of a disk at once can stop the VM.

**Consequences.**

- The aarch64 machine has a device tree instead of ACPI, so it refused the option at first. Decision
  0136 adds support for it.
- The recorded spec of a background VM, from which `kiln start` makes it again, follows the changes.
  The process of the VM is untrusted, so its report can only remove devices from the recorded spec,
  and never add one.
- VMs in a snapshot of an older release do not support hotplug after a restore.
- vhost-net is not available for an added network card, because the process cannot open
  `/dev/vhost-net`. [Decision 0234](0234-vhost-net-in-children-and-for-added-cards.md) removes this
  limit.

**Update of 28 December 2026: rings.** The control thread can no longer create an `io_uring`.
Another process creates the rings of VMs with hotplug ([0214](0214-rings-from-another-process.md)).
