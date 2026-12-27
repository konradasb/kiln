# 0180: Idle guests before benchmark snapshots

**Context.** The restore metrics of `cargo xtask bench` took the snapshot as soon as the guest
answered for the first time. On all three AWS hosts, a restored guest of 512 MiB then answered later
than one of 4 GiB with Kiln, but not with Firecracker. A trace on an Intel Pentium J5040 server
showed that a restored guest ran for between 2.0 and 6.1 ms before its answer, depending on the work
of its kernel that was pending in the snapshot. The amount of this work varies from one snapshot to
the next, and every restore repeats it.

Medians of 40 restores on the J5040 server from one snapshot for each column, until the guest
answers. The columns give the time between the first answer of the guest and the snapshot:

| | 0 s | 0.2 s | 1 s | 3 s |
|---|---:|---:|---:|---:|
| Kiln, 512 MiB | 8.3 ms | 8.2 ms | 8.4 ms | 8.1 ms |
| Firecracker, 512 MiB | 16.5 ms | 12.1 ms | 11.7 ms | 11.9 ms |
| Kiln, 4 GiB | 10.1 ms | 9.9 ms | 8.7 ms | 8.5 ms |
| Firecracker, 4 GiB | 16.1 ms | 13.0 ms | 12.5 ms | 13.2 ms |

An earlier measurement of the first column with other snapshots gave 14.9 ms for Kiln with 4 GiB,
and 12.6 ms for Firecracker with 512 MiB.

**Choice.** The guest is idle for one second before the snapshot, with every VMM. The clone density
already did the same ([0006](0006-how-benchmarks-compare-vmms.md)). The change applies to the
snapshot and restore metrics for 512 MiB and 4 GiB. A user who restores many guests from one
snapshot also takes it from a guest that has settled.

**Alternatives.**

- *Several snapshots for each run.* The median would hide the variation, but would still contain
  work that has nothing to do with the restore.
- *A longer idle time.* The results after three seconds were within 6% of those after one.

**Impact on published results.** The results from before this change are not comparable with later
ones. The series on the AWS hosts must be repeated for these metrics.
