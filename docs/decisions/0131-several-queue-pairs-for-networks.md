# 0131: Several queue pairs for networks

**Context.** With one queue pair, one vCPU of a guest receives all interrupts of a network card, and
all vCPUs share one transmit queue. `VIRTIO_NET_F_MQ` gives each vCPU its own pair. Cloud Hypervisor
55.0 supports it, with a thread for each pair. Firecracker 1.19.0 does not.

**Choice.** The field `queues` of a network card sets the number of queue pairs, from 1 to 64. The
default is 1.

- **A queue pair is a task, not a thread**, as for the queues of a disk
  ([0127](0127-several-queues-for-disks.md)). The tasks run on the threads of `io.workers`. The task
  of the first pair also serves the control queue.
- **A single pair does not offer the feature.** The device is then identical to that of earlier
  releases, whose snapshots remain restorable.
- **Each pair has a queue of the tap device.** An automatic network creates a device with as many
  queues. A device of the user needs the flag `multi_queue`.
- **Unselected queues are detached.** The driver starts with one pair, and selects more with a
  command. The kernel would otherwise deliver frames to queues without buffers. The ioctl
  `TUNSETQUEUE` needs no privilege, so a confined thread can execute the command.
- **The number of selected pairs is part of a snapshot**, as an optional field. A restored device
  attaches the same queues again.
- **A device with attached queues is in use.** The kernel lets several processes attach to a device
  with several queues, and divides the frames among them. Kiln and its SDKs read the number of
  attached queues with `ETHTOOL_GCHANNELS`, and refuse such a device.
- **The pairs share the egress filter, the rate limits and the metadata service.** The filter reads
  DNS responses to open questions. With several threads, a question could leave while another thread
  receives without an inspection. A receiver therefore holds a shared lock during a pass, and the
  sender of a question takes it exclusively.
- **Forks need a tap device with as many queues.** The client opens it, and passes one file for each
  queue.

**Rejected.**

- *A thread for each pair.* The evidence below shows that the gain comes from the queues.
- *One pair for each vCPU by default.* Most guests of Kiln have one or two vCPUs, and each pair costs
  two interrupt vectors, a file and a task.
- *Several pairs for passt.* passt serves a VM over one stream.
- *The lock of the filter for each frame.* It reduced the throughput of an automatic network with
  egress rules by 2 % from the guest and by 5 % to it (medians of 5 runs of 2 s on the lab host).
  With a lock for each pass, the medians of 8 runs were 12.8 and 13.6 Gbit/s, compared with 12.9 and
  13.5 Gbit/s before this change.

**Evidence.** TCP throughput with `iperf3` between a guest and its host over a tap device, in Gbit/s.
Each run takes 2 s.

Linux VM with nested virtualization on an Apple M4 with 8 CPUs. The guest has 4 vCPUs and 4
connections. The values are medians and ranges of 5 boots:

| VMM | Pairs, threads | Guest to host | Host to guest |
|---|---|---|---|
| Kiln | 1, 1 | 58.4 (57.6 to 65.2) | 28.7 (26.9 to 29.9) |
| Kiln | 4, 1 | 61.5 (60.8 to 66.7) | 73.4 (59.1 to 82.2) |
| Kiln | 4, 4 | 48.7 (43.6 to 49.4) | 61.4 (56.9 to 68.6) |
| Cloud Hypervisor 55.0 | 1, 1 | 9.1 (7.8 to 9.4) | 11.6 (10.0 to 11.8) |
| Cloud Hypervisor 55.0 | 4, 4 | 16.1 (13.0 to 16.5) | 19.6 (14.7 to 21.9) |

Lab host (Intel Pentium J5040). The guest has 2 vCPUs, 4 connections and 2 CPUs of the host. The
values are medians of 3 boots:

| Pairs, threads | Guest to host | Host to guest |
|---|---|---|
| 1, 1 | 13.9 | 12.0 |
| 2, 1 | 13.7 | 12.7 |
| 2, 2 | 14.4 | 13.7 |

- With 4 pairs, the guest on the Apple M4 receives 2.6 times as fast as with one. It sends at about
  the same rate.
- More threads are slower on the Apple M4, where 4 vCPUs, 4 threads and `iperf3` share 8 CPUs.
- A card with one pair is as fast as before this change: 13.4 against 13.4 Gbit/s from the guest, and
  22.3 against 21.8 Gbit/s to it, with 1 vCPU and one connection (medians of 5 boots on the lab host).

**Costs.** Each pair has two more interrupt vectors and one more open file. All pairs of a card with
the metadata service or with egress rules share a lock.
