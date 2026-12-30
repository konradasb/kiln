# Benchmarks

Performance of Kiln, Firecracker 1.19.0 and Cloud Hypervisor 55.0 on AWS servers. The goal is
for Kiln to beat both on every metric. It does not yet:

- **Kiln is the fastest on all hosts** at starting the VMM, booting Linux, writing a full snapshot,
  resuming a guest from one, and migrating a running VM. It also pauses the guest for the shortest
  time during a snapshot or a migration, and its VMs need the least memory. Only Kiln can fork a
  running VM.
- **Kiln starts 1,000 VMs in a quarter of a second on Intel.** It restores them from one snapshot,
  100 at a time, at 4,130 VMs/s. Firecracker reaches 1,462 VMs/s and Cloud Hypervisor 490 VMs/s.
  Each VM of Kiln needs 2.7 MiB of host memory, against 10.6 and 7.0 MiB. AMD and Graviton3 have not
  been measured yet.
- **Kiln has the fastest disks on all hosts,** except for sequential reads on Graviton3, where Cloud
  Hypervisor is ahead (14,528 against 14,067 MiB/s).
- **Kiln has the fastest shared directories on Intel and AMD.** On Graviton3, there is no result of
  another VMM for shared directories, because `virtiofsd` has no release for aarch64.
- **Kiln is level with Firecracker** in incremental snapshots on all hosts, in the `pause` call on
  Intel, and in concurrent launch on Graviton3.
- **Firecracker is ahead in some network metrics on Intel and AMD.** Without vhost-net, it has more
  TCP throughput from guest to host (42.3 against 41.1 Gbit/s on Intel, 71.9 against 69.4 Gbit/s on
  AMD), and on AMD also from host to guest (98.0 against 96.8 Gbit/s). With vhost-net, Kiln has the
  highest throughput on all hosts, but on Intel, a request and its response take 27.3 µs, against
  24.9 µs with Firecracker.
- **Cloud Hypervisor has the fastest `create` call on AMD and Graviton3** (0.38 against 0.46 ms on
  AMD). On Intel, it is level with Kiln.

`cargo xtask bench` runs these benchmarks and generated every number below. The samples are in
[`benchmarks/`](benchmarks/).

## Method

- Each VMM gets 30 runs, interleaved, after one discarded warm-up round.
- Each result is a median, with its 95% interval below it. The best result is bold only if the
  intervals do not overlap.
- The guest has 1 vCPU and, unless stated otherwise, 512 MiB. Every VMM boots the same Linux 6.18.53
  with the same arguments and the same root file system.
- The VMMs run on CPUs 2 and 3, and the harness on CPU 1. The three CPUs are separate cores of one
  NUMA node. A run starts only while other work uses at most 15% of the host. In the metrics with
  up to 1,000 guests, the VMMs run on CPUs 9 to 47 and the harness on CPUs 1 to 8.
- The CPUs of the servers run at a constant clock rate, without turbo ([decision
  0161](decisions/0161-processor-settings-for-benchmarks.md)).
- The kernel image is a sparse file, as `cp --sparse=always` creates it. All VMMs boot the same
  file.
- A snapshot counts as created when it is on disk. Cloud Hypervisor's API call returns before that,
  so its API time is not comparable and is given only for reference. The harness then syncs whatever
  the VMM has not synced itself. For Kiln there is nothing left to sync: its files are opened for
  that, and the harness, like Kiln's own client, makes the file names durable before it pauses the
  guest.
- The first API call, `create` or a restore, is sent 100 ms after the VMM starts accepting requests,
  as it would be for a VMM waiting for work. Whatever a VMM does before the request is not counted,
  and Kiln does some of its work then ([decision
  0071](decisions/0071-a-server-makes-ready-what-every-vm-needs.md), [decision
  0095](decisions/0095-work-deferred-until-after-the-create-response.md)). Two more metrics
  therefore measure from process start, without that pause.
- Each VMM restores the snapshot once before restores are timed. Kiln records the guest's initial
  working set in the snapshot during that restore. The other VMMs learn nothing from it.
- A guest is idle for one second before a snapshot that is restored later. Without this delay, the
  snapshot can contain pending work of the guest kernel, which every restored guest then does itself
  ([decision 0180](decisions/0180-idle-guests-before-benchmark-snapshots.md)).
- Memory overhead is measured three seconds after the guest has booted, by which time Kiln has
  unmapped its startup-only code ([decision 0047](decisions/0047-code-that-has-done-its-work.md)).
- A fork is timed from the start of the `kiln fork` command. The parent VM has used 200 MiB of its
  512 and has never been forked before. Two more metrics start at the API request, with the files of
  the child ready: a fork of a VM that has been idle for 100 ms, and the resume of a paused child
  that has been idle for as long ([decision 0108](decisions/0108-fork-latency.md)).
- Disks are files in host memory, and networks are TAP devices between the guest and its host.
- The 1,000 VMs from one snapshot run without jails. The dancers on the website are a simulation
  with the measured rates of these starts. A dot that stays lit stays the same VM, and every other
  dot of a frame is a new one, so a slower display falls behind and needs more new VMs for each
  frame. The frame rates therefore differ more than the start rates. The simulation leaves out the
  removal of VMs.

[Decision 0006](decisions/0006-how-benchmarks-compare-vmms.md) gives the rationale and the exact
definition of each metric.

## Hosts

The hosts are bare-metal instances of AWS in the region us-east-2. Each host exists only for its
series ([`lab/infrastructure/aws`](../lab/infrastructure/aws/README.md)).

| | Intel | AMD | Graviton3 |
|---|---|---|---|
| Results | [aws-intel](benchmarks/aws-intel.md) | [aws-amd](benchmarks/aws-amd.md) | [aws-arm](benchmarks/aws-arm.md) |
| Instance type | `m7i.metal-24xl` | `c8a.metal-24xl` | `c7g.metal` |
| Processor | Intel Xeon Platinum 8488C (Sapphire Rapids) | AMD EPYC 9R45 (Zen 5) | AWS Graviton3 (Arm Neoverse V1) |
| CPUs that Linux sees | 96, two for each core | 96, one for each core | 64, one for each core |
| RAM | 384 GiB | 192 GiB | 128 GiB |

All hosts run Debian 13 with Linux 6.12, and store snapshots on an EBS gp3 volume with 4,000 IOPS
and 1,000 MB/s.

[Benchmarks on a Pentium J5040](benchmarks/pentium-j5040.md) contains earlier results on a small and
slow machine with a quad-core Intel Pentium Silver J5040. [Nested
virtualization](nested-virtualization.md) has measurements of VMs within a VM on that machine.

## Comparison of the hosts

<!-- Host comparison generated by `cargo xtask generate-readme` from docs/benchmarks/ -->

| | Intel, `m7i.metal-24xl` | AMD, `c8a.metal-24xl` | Graviton3, `c7g.metal` |
|---|---:|---:|---:|
| Cold boot | **1.13× better** | **1.03× better** | **1.02× better** |
| VMM startup | **4.0× better** | **2.7× better** | **2.0× better** |
| Memory overhead per VM | **3.6× better** | **3.6× better** | **3.5× better** |
| Density: idle 128 MiB guests in 1 GiB | **1.07× better** | **1.07× better** | **1.06× better** |
| Concurrent launch: 16 guests of 128 MiB | **1.06× better** | **1.01× better** | level |
| API: create | level | 1.23× worse | 1.13× worse |
| API: boot | **12× better** | **7.6× better** | **6.2× better** |
| API: create and boot | **8.3× better** | **5.4× better** | **5.3× better** |
| API: pause | level | **1.16× better** | **1.30× better** |
| API: resume | **2.5× better** | **3.0× better** | **2.6× better** |
| API: VMM start to guest started | **3.6× better** | **2.9× better** | **2.5× better** |
| API: snapshot, 512 MiB | **2.9× better** | **1.20× better** | **1.71× better** |
| Snapshot create, 512 MiB | **6.8× better** | **2.9× better** | **4.2× better** |
| Restore to running, 512 MiB | **1.70× better** | **1.91× better** | **1.19× better** |
| Restore to answering on vsock, 512 MiB | **1.44× better** | **1.68× better** | **1.24× better** |
| VMM start to restored guest answering, 512 MiB | **1.06× better** | **1.30× better** | **1.06× better** |
| Guest pause for a snapshot, 512 MiB | **38× better** | **26× better** | **32× better** |
| Live migration, 512 MiB | **1.71× better** | **1.65× better** | **1.52× better** |
| Guest pause for a live migration, 512 MiB | **2.5× better** | **2.6× better** | **2.5× better** |
| Live migration, guest writing 64 MiB repeatedly | **1.45× better** | **1.35× better** | **1.25× better** |
| Guest pause for a live migration, guest writing 64 MiB repeatedly | **1.29× better** | **5.5× better** | **2.1× better** |
| Incremental snapshot create, 512 MiB | level | level | level |
| Memory for each of 10 guests restored from one snapshot | **2.4× better** | **2.5× better** | **1.61× better** |
| Network: TCP, guest to host | 1.03× worse | 1.04× worse | **1.04× better** |
| Network: TCP, host to guest, zero-copy sender | **1.08× better** | 1.01× worse | **1.07× better** |
| Network: TCP request and response | **1.31× better** | **1.42× better** | **1.41× better** |
| Network with vhost-net: TCP, guest to host | **1.13× better** | **1.31× better** | **1.34× better** |
| Network with vhost-net: TCP, host to guest, zero-copy sender | **1.10× better** | **1.15× better** | **1.28× better** |
| Network with vhost-net: TCP request and response | 1.10× worse | **1.25× better** | **1.20× better** |
| Block: 4k random read, QD1 | **1.66× better** | **1.57× better** | **1.36× better** |
| Block: 4k random write, QD1 | **1.68× better** | **1.55× better** | **1.36× better** |
| Block: 4k random read, QD32 | **1.50× better** | **1.08× better** | **1.14× better** |
| Block: 4k random write, QD32 | **1.50× better** | **1.09× better** | **1.06× better** |
| Block: 1M sequential read | **1.69× better** | **1.35× better** | 1.03× worse |
| Block: 1M sequential write | **1.57× better** | **2.3× better** | **1.21× better** |
| Shared directory: 4k random read, QD1 | **1.87× better** | **1.88× better** | – |
| Shared directory: 4k random write, QD1 | **1.86× better** | **1.90× better** | – |
| Shared directory: 4k random read, QD32 | **1.86× better** | **2.3× better** | – |
| Shared directory: 4k random write, QD32 | **1.72× better** | **2.4× better** | – |
| Shared directory: 1M sequential read | **1.14× better** | **1.52× better** | – |
| Shared directory: 1M sequential write | **4.8× better** | **5.0× better** | – |
| API: snapshot, 4 GiB | **7.2× better** | **5.9× better** | **7.1× better** |
| Snapshot create, 4 GiB | **22× better** | **23× better** | **23× better** |
| Restore to running, 4 GiB | **1.78× better** | **1.58× better** | **1.16× better** |
| Restore to answering on vsock, 4 GiB | **1.48× better** | **1.52× better** | **1.24× better** |
| VMM start to restored guest answering, 4 GiB | **1.05× better** | **1.27× better** | **1.06× better** |
| 1,000 guests from one snapshot, 100 at a time | **2.8× better** | – | – |
| VMM start to restored guest answering, 100 at a time: median | **1.98× better** | – | – |
| VMM start to restored guest answering, 100 at a time: p99 | **4.4× better** | – | – |
| Memory of the host for each of 1,000 guests from one snapshot | **2.6× better** | – | – |
| 50 restored clones of an idle 1 GiB guest: total RSS | **1.72× better** | **1.67× better** | **1.39× better** |
| 50 restored clones of an idle 1 GiB guest: total PSS | **3.2× better** | **3.2× better** | **1.82× better** |
| 50 restored clones of an idle 1 GiB guest: private memory per clone | **3.5× better** | **3.5× better** | **1.91× better** |
| 50 restored clones of an idle 1 GiB guest: total host memory | **2.4× better** | **2.5× better** | **1.56× better** |

<!-- End of the generated host comparison -->

## Results by release

The table shows the main results of Kiln in each measured release. A result is a median of 30 runs,
with its 95% interval below it. Lower is better for all of them.

Each series runs on a new instance of the same type, and such instances are not equally fast. On
Intel, a full snapshot of a guest with 512 MiB took between 71 and 133 ms with the same code for
snapshots ([analysis](#analysis)). A small difference between two releases can therefore come from
the host.

<!-- Results by release generated by `cargo xtask generate-readme` from docs/benchmarks/ -->

| | Release | Intel, `m7i.metal-24xl` | AMD, `c8a.metal-24xl` | Graviton3, `c7g.metal` |
|---|---|---:|---:|---:|
| Cold boot, ms | 1.0.0 | 62.44<br>61.95 to 62.95 | 64.27<br>63.86 to 64.42 | 34.86<br>34.69 to 34.96 |
| Memory overhead per VM, MiB | 1.0.0 | 1.33<br>1.33 to 1.33 | 1.32<br>1.32 to 1.33 | 1.29<br>1.29 to 1.30 |
| Fork: command to child running, 512 MiB, ms | 1.0.0 | 3.24<br>3.23 to 3.25 | 3.51<br>3.47 to 3.56 | 3.42<br>3.31 to 3.51 |
| Fork: command to 10 children running, 512 MiB, ms | 1.0.0 | 20.89<br>20.40 to 22.60 | 22.06<br>21.51 to 23.02 | 19.69<br>19.18 to 19.97 |
| Restore to running, 512 MiB, ms | 1.0.0 | 1.54<br>1.52 to 1.56 | 1.23<br>1.19 to 1.30 | 1.51<br>1.51 to 1.52 |
| Restore to answering on vsock, 512 MiB, ms | 1.0.0 | 3.70<br>3.68 to 3.77 | 3.37<br>3.05 to 3.73 | 2.75<br>2.74 to 2.77 |
| Snapshot create, 4 GiB, ms | 1.0.0 | 218.7<br>217.5 to 219.4 | 182.1<br>180.4 to 182.9 | 194.9<br>194.1 to 195.9 |
| Guest pause for a snapshot, 512 MiB, ms | 1.0.0 | 5.85<br>3.81 to 7.20 | 5.68<br>4.65 to 6.08 | 5.59<br>5.20 to 6.08 |
| Live migration, 512 MiB, ms | 1.0.0 | 122.0<br>121.3 to 122.4 | 59.60<br>59.44 to 59.80 | 75.26<br>74.76 to 75.53 |
| 50 restored clones of an idle 1 GiB guest: total host memory, MiB | 1.0.0 | 130.9<br>130.8 to 131.1 | 123.2<br>122.9 to 123.4 | 87.57<br>87.45 to 87.80 |

<!-- End of the generated results by release -->

- **1.0.0** was not measured with the published binaries. The measured programs are release builds of
  `cargo xtask bench` from the source of 27 December 2026, a few hours before the release. The later
  commits up to the tag `v1.0.0` changed only documentation, tests and development tools, and not
  the code of the VMM.
- **1.0.1** has no complete series.

## Analysis

- **Disks and shared directories.** The worker thread of Kiln polls the queue for up to 50 µs after
  a request, and thereby saves the wakeup for the next one ([decision
  0123](decisions/0123-synchronous-disk-io-on-tmpfs-and-queue-polling.md)). A busy disk therefore
  uses more CPU time on a second CPU. The disk images are in host memory, so the results show the
  cost of the VMM and not the speed of a drive.
- **Snapshots.** Kiln does not write memory that the guest never used, and the other VMMs write all
  of it. The guest here has only booted, which is the best case for Kiln. A guest that has used all
  its memory gains less.
- **Snapshots and writeback throttling.** Linux throttles buffered writes to an SSD by default
  (`wbt_lat_usec`), and background writes most. In the first series, Kiln started the write-back of
  the memory file early, as background writes. Since then, the sync writes the whole file ([decision
  0181](decisions/0181-write-back-of-snapshot-memory-by-the-sync.md)). A full snapshot of a guest
  with 512 MiB took 151 ms on Intel, 138 ms on AMD and 131 ms on Graviton3 in the first series, and
  133, 113 and 102 ms in the second. For a guest with 4 GiB, it took 246, 218 and 232 ms in the
  first series, and 219, 181 and 195 ms in the second. The third series, which the tables show, is
  close to the second, except on Intel with 512 MiB (71 ms). This value depends on the instance: two
  later series with the same code for snapshots took 76 and 133 ms on two instances of the same
  type, and Firecracker took 481 and 452 ms. The cause of the difference is not known. The
  throttling still affects all three VMMs, because the hosts have the default settings.
- **Restore.** Part of the lead comes from the working set, which Kiln records and the other VMMs do
  not. In the first series, a 512 MiB guest took longer to answer than one of 4 GiB, and on
  Graviton3 longer than with Firecracker. Its snapshot contained pending work of the guest kernel.
  The guest is now idle before the snapshot, and both sizes take equally long.
- **Live migration.** The guest has used 200 of its 512 MiB, and moves between two processes on one
  host over a Unix socket. The result shows the cost of the VMM, and not the speed of a network.
  Kiln creates the VM at the destination before it pauses the guest ([decision
  0179](decisions/0179-vm-creation-before-the-migration-pause.md)).
- **`create`.** Kiln creates the VM in this call, and the other VMMs in `boot`. The two calls
  together take 1.4 ms with Kiln, 12.1 ms with Firecracker and 11.4 ms with Cloud Hypervisor on
  Intel, 1.4, 7.4 and 7.4 ms on AMD, and 1.0, 5.3 and 5.3 ms on Graviton3.
- **VMM start to a restored guest.** The published times have an error of up to 1 ms for all three
  VMMs, because the benchmark tried to connect to a new VMM only once per millisecond. The interval
  is now 50 µs. With it, Firecracker was ahead on Graviton3 in a later series, with 4.03 ms against
  4.20 ms. Since then, Kiln opens its API socket earlier ([decision
  0217](decisions/0217-api-socket-before-the-preparation.md)), and is ahead by 3% on Graviton3. The
  following series include this change. The guest has 512 MiB:

  | | Kiln | Firecracker | Cloud Hypervisor |
  |---|---:|---:|---:|
  | Intel | 4.49 ms (4.47 to 4.55) | 5.72 ms (5.66 to 5.82) | 10.72 ms (10.63 to 10.76) |
  | AMD | 4.31 ms (4.26 to 4.33) | 5.28 ms (5.22 to 5.33) | 9.45 ms (9.40 to 9.50) |
  | Graviton3 | 3.88 ms (3.84 to 3.92) | 3.98 ms (3.96 to 4.02) | 8.22 ms (8.19 to 8.28) |

- **Two groups of samples on Graviton3.** In the published series, the times from VMM start to a
  restored guest form two groups with Kiln. For a guest of 4 GiB, 26 runs took 4.3 to 4.5 ms, and 4
  took 4.7 to 5.0 ms. In the slower group, the thread that reads the working set and the vCPU shared
  a CPU, while the other CPU was idle. Kiln now keeps them apart ([decision
  0218](decisions/0218-loader-placement-after-a-restore.md)).
- **Incremental snapshots on Graviton3.** Kiln took 37.9 ms in the first series, against 20.0 ms
  with Firecracker, and takes 20.2 ms now, against 23.7 ms, with overlapping intervals. The changes
  are the same as on Intel, see below.
- **Cold boot on AMD.** Kiln took 68.7 ms in the first series, 3% longer than Firecracker, and takes
  64.3 ms now, against 66.5 ms. A change after the first series avoids exits to the VMM during the
  boot of Linux ([decision 0169](decisions/0169-fewer-exits-during-a-linux-boot.md)).
- **Network request latency.** Kiln polls the queues of a network for a short time after a request
  ([decision 0165](decisions/0165-queue-polling-for-networks.md)). Before this change, a request and
  its response took 29.7 µs on Intel, and now take 19.0 µs, against 25.0 µs with Firecracker.
- **Incremental snapshots on Intel.** Kiln took 32.5 ms in the first series, 25.8 ms in the second
  and 20.7 ms in the third. Since a change after the first series, Kiln syncs the files concurrently
  and writes nearby changed pages with one disk request (decisions
  [0164](decisions/0164-concurrent-syncs-of-a-snapshot.md) and
  [0173](decisions/0173-incremental-snapshots-on-cloud-volumes.md)).
- **Memory overhead on Intel.** It rose from 1.11 to 1.21 MiB between the first two series, because
  more pages of the program stay mapped, and is 1.33 MiB in the third. VMs on one host share these
  pages, and the number of idle guests per GiB rose from 13.4 to 14.5. One cause of the latter is
  that Kiln leaves the holes of a sparse kernel image unallocated ([decision
  0151](decisions/0151-holes-of-kernel-images.md)).
