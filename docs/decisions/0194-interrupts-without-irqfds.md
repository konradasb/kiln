# 0194: Interrupts without irqfds

**Context.** Each device interrupt was an eventfd that KVM watched (*irqfd*), as in Firecracker and
Cloud Hypervisor. Concurrent restores did not scale with this. On an AWS m7i.metal-24xl server, 100
jailed VMs restored at once started at 3,190 VMs/s, and 500 at once at only 469 VMs/s.

A profile of the host during the restore of 500 VMs showed 57 % of all CPU samples in the spinning
part of a mutex (`osq_lock`). 41 % of all samples came from the registration and the removal of
irqfds. On processors with posted interrupts, KVM registers each irqfd with the kernel module
`irqbypass`, which serves device passthrough. Until Linux 6.16, this module has one mutex and one
linked list for the irqfds of all VMs, and searches the list for each new one. Linux 6.17 replaces
the list with an xarray.

**Measured** on an Intel Pentium Silver J5040 with a guest that counts interrupts, from the sender's
side:

| | eventfd | `KVM_SIGNAL_MSI` |
|---|---:|---:|
| Thread without a seccomp filter | 812 to 828 ns | 811 to 816 ns |
| Worker thread with its filter | 907 to 937 ns | 967 to 989 ns |

**Choice.**

- **A device in the VM process passes its interrupt message to KVM** with `KVM_SIGNAL_MSI`, and
  raises a pin of the GIC with `KVM_IRQ_LINE`. Such an interrupt needs no eventfd, no interrupt line
  and no route.
- **Only vhost-net and vhost-user get eventfds.** Their back ends have no access to the VM. A device
  requests the events when its driver is ready. An interrupt changes to an event without losing its
  mask or its pending bit.
- **The mask and the pending bit are in Kiln.** A device holds the lock of an interrupt while it
  raises the interrupt. After the guest has masked a vector, no interrupt of this vector arrives any
  more.
- **`KVM_SIGNAL_MSI` is allowed for the vCPU, worker and control threads,** and also `KVM_IRQ_LINE`
  on aarch64. Both only interrupt the process's own guest. A vCPU thread may also create eventfds,
  because it starts a device when the driver is ready.

**Rejected.**

- *Another order or a limit of concurrent restores.* It hides the cost, and other VMMs on the host
  still cause it.
- *Linux 6.17 or later as a requirement.* The distributions with long support have older kernels.
  The registration also remains a cost for each VM on newer ones.
- *Irqfds that are connected at the first interrupt.* The cost would remain for each interrupt that
  a guest uses.

**Evidence.** AWS m7i.metal-24xl (Intel, 96 CPUs), Linux 6.12, 26 December 2026, 30 runs, medians.
VMMs on 39 cores, harness on 8 others.

| Restored VMs | Before | Now |
|---|---:|---:|
| 500 in jails at once: rate | 478 VMs/s | 4,510 VMs/s |
| 500 in jails at once: median time until the guest answers | 807 ms | 57.9 ms |
| 1,000 without jails, 100 at a time: rate | 420 VMs/s | 4,133 VMs/s |
| 1,000 without jails, 100 at a time: median time until the guest answers | 220 ms | 23.2 ms |
| 1,000 without jails, 100 at a time: 99th percentile | 585 ms | 41.6 ms |

In the test with 1,000 VMs, Firecracker 1.19.0 reached 1,458 VMs/s and Cloud Hypervisor 55.0 reached
487 VMs/s.

**Cost.** `write` is always allowed, so the kernel skips the seccomp filter for it. `ioctl` depends
on its arguments, so the filter runs for each interrupt. This is visible only on the slower Pentium
host, in the latency of a 4 KiB disk request at queue depth 1:

| Host | Request | eventfd | `KVM_SIGNAL_MSI` |
|---|---|---:|---:|
| AWS m7i.metal-24xl, 25 runs | read | 5.58 µs | 5.59 µs |
| | write | 5.96 µs | 5.95 µs |
| Intel Pentium Silver J5040, 10 runs | read | 21.1 µs | 21.4 µs |
| | write | 21.8 µs | 22.3 µs |

The network is level on the AWS server: 16.3 µs with eventfds and 16.1 µs now for a TCP request and
response, 16 runs.
