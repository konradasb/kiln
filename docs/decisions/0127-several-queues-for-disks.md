# 0127: Several queues for disks

**Context.** With one queue, all vCPUs of a guest share one submission lock, and one vCPU receives
all interrupts. `VIRTIO_BLK_F_MQ` gives each vCPU its own queue. Firecracker 1.19.0 and Cloud
Hypervisor 55.0 both support it, with a thread for each queue.

**Choice.** The field `queues` of a disk sets the number of queues, from 1 to 64. The default is 1.

- **A queue is a task, not a thread.** Each queue has its own task and its own `io_uring`. The tasks
  run on the existing threads of `io.workers`, which receive the queues of the disks in turn. The
  two settings are independent.
- **A single queue does not offer the feature.** The device is then identical to that of earlier
  releases, whose snapshots remain restorable.
- **The queues share the overlay behind a mutex.** The map of the overlay must be the same for all
  queues. No system call for I/O runs under this lock.
- **One task commits for all queues.** The flushes that wait in any queue share one commit. The task
  that starts it executes all steps, and wakes the tasks of the other queues at its end through an
  eventfd for each queue. A flush therefore covers the completed writes of all queues.
- **A broken queue hands its commit over.** The guest can break the queue whose task executes the
  commit. The task ends the commit, and another task starts a new one, so that the other queues
  neither wait forever nor block a pause.
- **The events are created with the device.** A confined vCPU thread starts the tasks when the
  driver activates the device, and it has no permission to create files.
- **The queues share the rate limits** of the disk. The statistics are separate counters for each
  queue, which are summed when they are read.

**Rejected.**

- *A thread for each queue.* The evidence below shows that the gain comes from the queues. More
  threads add little, and cost performance if the host has no free CPU for them.
- *One queue for each vCPU by default.* Each queue needs a ring and an interrupt. Most guests of
  Kiln have one or two vCPUs, and the default would also have to stay constant across snapshots.

**Evidence.** 4 KiB random reads with `fio`, direct I/O and one job for each vCPU. The image has
512 MiB. The values are medians of 3 boots, in IOPS.

Lab host (Intel Pentium J5040), 2 vCPUs, with 3 CPUs for the VM:

| Queues, workers | tmpfs, depth 32 | ext4, depth 1 | ext4, depth 32 |
|---|---|---|---|
| 1, 1 | 245,533 | 70,605 | 227,216 |
| 2, 1 | 280,390 | 84,375 | 277,349 |
| 2, 2 | 174,043 | 73,021 | 160,744 |

Linux VM with nested virtualization on an Apple M4, 4 vCPUs, with 8 CPUs for the VM:

| Queues, workers | tmpfs, depth 1 | tmpfs, depth 32 | ext4, depth 1 | ext4, depth 32 |
|---|---|---|---|---|
| 1, 1 | 18,679 | 442,936 | 18,561 | 448,814 |
| 4, 1 | 32,032 | 602,631 | 33,989 | 634,035 |
| 4, 2 | 34,026 | 649,805 | 33,485 | 632,527 |
| 4, 4 | 30,748 | 579,015 | 30,057 | 619,693 |

- With one worker, several queues read 14 to 22 % faster on the lab host, and 36 to 83 % faster on
  the Apple M4.
- 4 KiB random writes to the tmpfs at depth 32 gain less on the lab host: 6 % with two queues on one
  worker, from 238,169 to 252,679 IOPS.
- A second worker is at most 8 % faster on the Apple M4. On the lab host, it makes reads 13 to 42 %
  slower than with one worker, because two vCPUs and two workers share 3 CPUs.
- A disk with one queue is as fast as before this change: 49,740 against 49,440 IOPS at depth 1, and
  147,200 against 149,190 IOPS at depth 32. The ranges of 6 boots overlap.

**Costs.**

- Each queue has a ring of its own, and an additional interrupt vector.
- All reads and writes of a disk with an overlay take an uncontended lock if the disk has one queue.
