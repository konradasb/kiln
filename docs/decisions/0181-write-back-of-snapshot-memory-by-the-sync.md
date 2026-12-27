# 0181: Write-back of snapshot memory by the sync

**Context.** Kiln requested the write-back of the memory file with `sync_file_range` after each 8
MiB, so that the disk was busy during the copy
([0173](0173-incremental-snapshots-on-cloud-volumes.md)). In the AWS series of 26 December 2026, a
full snapshot of a 512 MiB guest took 66 to 79 ms longer than in the previous series, on all three
hosts.

The cause is the writeback throttling of Linux (`blk-wbt`), which is on by default. It limits the
buffered writes in flight, and gives background writes the lowest limit. `sync_file_range` issues
background writes, and `fsync` does not. A trace showed that each request for 8 MiB blocked the copy
for 7 to 16 ms.

**Choice.** Kiln writes the memory to the page cache, and the sync writes the whole file to the
disk. Only the state file still has an early write-back. It is small, and the sync of the memory
then records the blocks of both files in the journal at once.

**Evidence.** The duration of `kiln snapshot create`, medians of interleaved runs:

| Host and guest | Runs | Early write-back | Sync only |
|---|---:|---:|---:|
| m7i.metal-24xl, gp3 volume, 512 MiB, directly after the boot | 6 | 139 ms | **81 ms** |
| The same, after one idle second | 6 | 161 ms | **120 ms** |
| m7i.metal-24xl, 2 GiB, of which 600 MiB contain random data | 2 | 879 ms | **780 ms** |
| Lab host (Pentium J5040, SATA SSD), the same 2 GiB guest | 4 | 4.2 s | 4.3 s |

On the lab host, single runs took between 3.3 and 5.9 s, so the variants do not differ measurably.
In the published benchmark (30 interleaved runs, idle guest), a full snapshot of a 512 MiB guest
takes 133 instead of 151 ms on Intel, and 113 instead of 138 ms on AMD.

With throttling off (`wbt_lat_usec` = 0), both variants took 60 to 63 ms on the m7i.metal-24xl host.
Kiln does not change this setting, because it belongs to the operator and affects all programs.

**Cost.** The file is in the page cache until the sync. A host with little free memory starts the
write-back itself, at `vm.dirty_background_ratio`.

**Rejected.**

- *An asynchronous `fsync` after each 8 MiB.* It took 124 and 125 ms for the 512 MiB guest, and 0.6
  and 5.4 s in the two runs with the large guest.
- *Direct I/O.* It is exempt from the throttling, but a raw file of 40 MiB in 730 parts took longer
  than with the page cache.
- *Filling gaps of up to 15 unchanged pages, for fewer requests.* The results varied between 77 and
  116 ms without a clear gain, and the file grew by 10%.
