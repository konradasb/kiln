# 0044: PCI as the only virtio transport

**Context.** Firecracker guests discover their devices over MMIO unless Firecracker is started with
`--enable-pci`. No guest requires MMIO from Kiln (decision 0013), so MMIO would have to be faster to
justify it.

**Measured** with Firecracker 1.19.0, which supports both transports, on the lab host and with the
same guest. The figures are medians of 40 boots, and of 6 runs of each fio workload on a
memory-backed disk on the host:

| | MMIO | PCI |
|---|---:|---:|
| Cold boot | 117.2 ms | 121.4 ms |
| 4k random read, queue depth 1 | 18,304 IOPS | 33,981 IOPS |
| 4k random write, queue depth 1 | 18,042 IOPS | 32,822 IOPS |
| 4k random read, queue depth 32 | 61,345 IOPS | 95,044 IOPS |
| 4k random write, queue depth 32 | 62,664 IOPS | 97,227 IOPS |
| 1M sequential read | 3,403 MiB/s | 3,488 MiB/s |

With MMIO, after each interrupt the driver reads a register to find the interrupt cause, and writes
another to acknowledge it. Both accesses cause a VM exit to the VMM. With PCI, each queue has its
own message-signalled interrupt (MSI-X), so the driver has no cause to query.

Kiln boots its guest from an initramfs in 111.7 ms, and in 107.9 ms with `pci=off`, where Linux
probes no bus and finds no device. So **MMIO could save 3.8 ms at most**, even if the transport
itself cost nothing.

**Choice.** Kiln supports PCI and not MMIO. A second transport would double the number of registers
exposed to a hostile guest, and its disk IOPS would be only about half to two thirds of those over
PCI.

**Left to do.** Some of the 3.8 ms may be recoverable with PCI too.
