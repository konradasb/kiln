# 0209: Normal time slices at a snapshot

**Context.** The threads of a VM have time slices of 12 ms for two seconds after the start
([0035](0035-long-turns-while-a-vm-starts.md)). A snapshot in these two seconds could pause the
guest for about 15 ms instead of 5 ms, on a server with two CPUs for the VM. A trace showed the
cause:

- The I/O thread sent an interrupt to the guest, and the loader thread preempted it.
- The loader thread wrote the memory to the page cache for 14.5 ms, until the end of its long time
  slice and the next timer tick.
- The I/O thread waited on the same CPU in the meantime. The guest had resumed, but received no
  response from its devices. The other CPU was idle.

**Choice.**

- **The loader thread has a long time slice only while it loads the boot files.** It restores the
  normal one before it waits for requests. Linux determines the end of a time slice when a thread
  wakes up, and does not preempt the thread earlier. A shorter time slice that is requested only
  when a snapshot begins has no effect on this snapshot.
- **The first request of a snapshot restores the normal time slices of all other threads**, even if
  the two seconds have not passed. A guest with a snapshot has usually booted.

**Measured** with `cargo xtask bench`, metric `snapshot-pause`, on an AWS `m7i.metal-24xl` (Linux
6.12, two CPUs for the VMM, other VMs on the other CPUs), with a guest of 512 MiB whose memory is
200 MiB random data. Medians of 30 interleaved runs with 95% intervals:

| | Pause |
|---|---:|
| 12 ms for all threads | 13.5 ms (3.2 to 15.5) |
| Normal time slices | 6.6 ms (6.1 to 7.3) |

Other metrics of the same two builds, on the same server. Medians of 20 interleaved runs with 95%
intervals:

| | 12 ms for all threads | Normal time slices |
|---|---:|---:|
| Launch rate, 16 guests of 128 MiB at once | 24.39 per second (24.15 to 24.45) | 24.63 per second (24.49 to 24.77) |
| Restore until the guest answers on vsock | 3.92 ms (3.65 to 4.07) | 3.38 ms (3.25 to 3.48) |
| Cold boot | 69.8 ms (68.5 to 70.7) | 68.3 ms (63.6 to 70.0) |
| Snapshot of 512 MiB | 132.7 ms (126.5 to 133.9) | 129.0 ms (127.4 to 133.7) |

**Rejected.**

- *A longer time slice for the loader than for the other threads.* Since Linux 6.12, a waking thread
  can preempt a thread with a longer time slice. The pause was nevertheless 14.7 ms (8.5 to 15.3) in
  the same series.
- *Write-back of the memory in parts of 2 or 8 MiB before the sync*, so that one long system call
  does not occupy the CPU. The long pauses remained, and the snapshot took 152 ms instead of 131 ms
  with 2 MiB.

**Update of 28 December 2026.** Kiln no longer changes the time slices of its threads
([0213](0213-normal-time-slices-during-a-start.md)).
