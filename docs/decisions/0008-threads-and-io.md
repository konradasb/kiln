# 0008: Threading and I/O model

**Context.** Firecracker runs all devices on one event loop. Cloud Hypervisor gives each virtio
device its own threads. On an Intel Pentium J5040 server:

| | Firecracker | Cloud Hypervisor |
|---|---:|---:|
| Memory overhead per VM | 4.8 MiB | 9.9 MiB |
| 4k random read at QD32, one trial run | 61k IOPS | 116k IOPS |

Threading explains only part of either difference. The IOPS gap is mostly due to io_uring, which
Firecracker does not use by default.

**Options.**

1. A single event loop for everything.
2. Dedicated threads for each device.
3. Workers to which queues are assigned.

**Choice.** Option 3:

- One worker by default, and more if the spec requests them. Each worker can take any set of queues.
- io_uring for disks from the first version, with a fallback for hosts that forbid it.
- Workers use epoll, and each ring signals its completions to epoll through an eventfd.
- No async runtime.

**Why.** Option 3 has the footprint of option 1 and the reach of option 2, and the user chooses
between them at run time. A device is written once, as a task that never blocks. The cost is that a
blocking task would stall the others. A task may therefore make only non-blocking calls, and handles
a bounded number of requests at a time.
