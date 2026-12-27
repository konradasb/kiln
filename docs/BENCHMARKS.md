# Benchmarks

Performance of Kiln, Firecracker 1.19.0 and Cloud Hypervisor 55.0 on AWS servers. The goal is
for Kiln to beat both on every metric. It does not yet:

- **Kiln is the fastest on all hosts** at starting the VMM, booting Linux, writing a full snapshot,
  resuming a guest from one, and migrating a running VM. It also pauses the guest for the shortest
  time during a snapshot or a migration, and its VMs need the least memory. Only Kiln can fork a
  running VM.
- **Kiln starts 1,000 VMs in a quarter of a second on Intel.** It restores them from one snapshot,
  100 at a time, at 4,133 VMs/s. Firecracker reaches 1,458 VMs/s and Cloud Hypervisor 487 VMs/s.
  Each VM of Kiln needs 2.7 MiB of host memory, against 10.6 and 7.0 MiB. AMD and Graviton3 have not
  been measured yet.
- **Kiln has the fastest disks on all hosts,** except for sequential reads on Graviton3, where it is
  level with Cloud Hypervisor.
- **Kiln has the fastest shared directories on Intel and AMD.** On Graviton3, there is no result of
  another VMM for shared directories, because `virtiofsd` has no release for aarch64.
- **Kiln is level with Firecracker on Intel and AMD** in the `create` call, incremental snapshots
  and TCP throughput from guest to host. On Intel, both are also level in the `pause` call. On AMD,
  both are level in TCP throughput from host to guest. On Graviton3, both are level in concurrent
  launch.
- **Firecracker is ahead on Graviton3** in the `pause` call (0.114 against 0.131 ms).
- **Cloud Hypervisor has the fastest `create` call on all hosts** (0.47 against 0.56 ms on Intel).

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
series ([`lab/aws`](../lab/aws/README.md)).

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
slow machine with a quad-core Intel Pentium Silver J5040. That page also has the
results for shared directories and nested virtualization.

## Comparison of the hosts

<!-- Host comparison generated by `cargo xtask readme` from docs/benchmarks/ -->

| | Intel, `m7i.metal-24xl` | AMD, `c8a.metal-24xl` | Graviton3, `c7g.metal` |
|---|---:|---:|---:|
| Cold boot | **1.13× better** | **1.04× better** | **1.02× better** |
| VMM startup | **3.7× better** | **2.8× better** | **1.99× better** |
| Memory overhead per VM | **4.0× better** | **4.3× better** | **3.5× better** |
| Density: idle 128 MiB guests in 1 GiB | **1.07× better** | **1.07× better** | **1.06× better** |
| Concurrent launch: 16 guests of 128 MiB | **1.06× better** | **1.01× better** | level |
| API: create | 1.18× worse | 1.28× worse | 1.39× worse |
| API: boot | **10× better** | **7.2× better** | **6.0× better** |
| API: create and boot | **6.9× better** | **5.1× better** | **4.8× better** |
| API: pause | level | **1.15× better** | 1.15× worse |
| API: resume | **2.7× better** | **2.6× better** | **1.96× better** |
| API: VMM start to guest started | **3.2× better** | **2.9× better** | **2.4× better** |
| API: snapshot, 512 MiB | **1.53× better** | **1.23× better** | **1.70× better** |
| Snapshot create, 512 MiB | **3.6× better** | **2.9× better** | **4.2× better** |
| Restore to running, 512 MiB | **1.72× better** | **1.69× better** | **1.15× better** |
| Restore to answering on vsock, 512 MiB | **1.43× better** | **1.61× better** | **1.22× better** |
| VMM start to restored guest answering, 512 MiB | **1.22× better** | **1.28× better** | **1.04× better** |
| Guest pause for a snapshot, 512 MiB | **41× better** | **46× better** | **44× better** |
| Live migration, 512 MiB | **1.70× better** | **1.60× better** | **1.45× better** |
| Guest pause for a live migration, 512 MiB | **2.2× better** | **2.3× better** | **2.2× better** |
| Live migration, guest writing 64 MiB repeatedly | **1.44× better** | **1.35× better** | **1.20× better** |
| Guest pause for a live migration, guest writing 64 MiB repeatedly | **1.27× better** | **5.2× better** | **1.91× better** |
| Incremental snapshot create, 512 MiB | level | level | **1.23× better** |
| Memory for each of 10 guests restored from one snapshot | **2.5× better** | **2.5× better** | **1.58× better** |
| Network: TCP, guest to host | level | level | **1.07× better** |
| Network: TCP, host to guest, zero-copy sender | **1.08× better** | level | **1.08× better** |
| Network: TCP request and response | **1.35× better** | **1.46× better** | **1.43× better** |
| Network with vhost-net: TCP, guest to host | **1.14× better** | **1.31× better** | **1.34× better** |
| Network with vhost-net: TCP, host to guest, zero-copy sender | **1.10× better** | **1.15× better** | **1.28× better** |
| Network with vhost-net: TCP request and response | level | **1.25× better** | **1.21× better** |
| Block: 4k random read, QD1 | **1.72× better** | **1.57× better** | **1.38× better** |
| Block: 4k random write, QD1 | **1.72× better** | **1.56× better** | **1.38× better** |
| Block: 4k random read, QD32 | **1.53× better** | **1.08× better** | **1.14× better** |
| Block: 4k random write, QD32 | **1.50× better** | **1.07× better** | **1.06× better** |
| Block: 1M sequential read | **1.69× better** | **1.34× better** | level |
| Block: 1M sequential write | **1.50× better** | **2.2× better** | **1.25× better** |
| Shared directory: 4k random read, QD1 | **1.93× better** | **1.90× better** | – |
| Shared directory: 4k random write, QD1 | **1.92× better** | **1.91× better** | – |
| Shared directory: 4k random read, QD32 | **1.83× better** | **2.3× better** | – |
| Shared directory: 4k random write, QD32 | **1.72× better** | **2.5× better** | – |
| Shared directory: 1M sequential read | **1.14× better** | **1.51× better** | – |
| Shared directory: 1M sequential write | **4.8× better** | **5.0× better** | – |
| API: snapshot, 4 GiB | **7.2× better** | **6.2× better** | **7.1× better** |
| Snapshot create, 4 GiB | **22× better** | **23× better** | **23× better** |
| Restore to running, 4 GiB | **1.79× better** | **1.51× better** | **1.10× better** |
| Restore to answering on vsock, 4 GiB | **1.58× better** | **1.51× better** | **1.21× better** |
| VMM start to restored guest answering, 4 GiB | **1.24× better** | **1.27× better** | **1.05× better** |
| 1,000 guests from one snapshot, 100 at a time | **2.8× better** | – | – |
| VMM start to restored guest answering, 100 at a time: median | **2.0× better** | – | – |
| VMM start to restored guest answering, 100 at a time: p99 | **4.5× better** | – | – |
| Memory of the host for each of 1,000 guests from one snapshot | **2.6× better** | – | – |
| 50 restored clones of an idle 1 GiB guest: total RSS | **1.74× better** | **1.70× better** | **1.43× better** |
| 50 restored clones of an idle 1 GiB guest: total PSS | **3.3× better** | **3.3× better** | **1.85× better** |
| 50 restored clones of an idle 1 GiB guest: private memory per clone | **3.6× better** | **3.6× better** | **1.93× better** |
| 50 restored clones of an idle 1 GiB guest: total host memory | **2.4× better** | **2.5× better** | **1.57× better** |

<!-- End of the generated host comparison -->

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
  0181](decisions/0181-write-back-of-snapshot-memory-by-the-sync.md)), and a full snapshot takes
  less time: 133 instead of 151 ms on Intel, 113 instead of 138 ms on AMD and 102 instead of 131 ms
  on Graviton3 for a guest of 512 MiB, and 219 instead of 246 ms, 181 instead of 218 ms and 195
  instead of 232 ms for one of 4 GiB. The throttling still affects all three VMMs, because the hosts
  have the default settings.
- **Restore.** Part of the lead comes from the working set, which Kiln records and the other VMMs do
  not. In the previous series, a 512 MiB guest took longer to answer than one of 4 GiB, and on
  Graviton3 longer than with Firecracker. Its snapshot contained pending work of the guest kernel.
  The guest is now idle before the snapshot, and both sizes take equally long.
- **Live migration.** The guest has used 200 of its 512 MiB, and moves between two processes on one
  host over a Unix socket. The result shows the cost of the VMM, and not the speed of a network.
  Kiln creates the VM at the destination before it pauses the guest ([decision
  0179](decisions/0179-vm-creation-before-the-migration-pause.md)).
- **`create`.** Kiln creates the VM in this call, and the other VMMs in `boot`. The two calls
  together take 1.6 ms with Kiln, 12.2 ms with Firecracker and 11.0 ms with Cloud Hypervisor on
  Intel, and 1.4, 7.3 and 7.4 ms on AMD.
- **VMM start to a restored guest on Graviton3.** The samples of Kiln form two groups. For a guest
  of 4 GiB, 28 runs took 4.3 to 4.5 ms, and 2 took 4.9 ms, against 4.7 ms with Firecracker. In the
  previous series, 19 of 30 runs were in the slower group. Its cause is not known yet.
- **Incremental snapshots on Graviton3.** Kiln took 37.9 ms in the first series, against 20.0 ms
  with Firecracker, and takes 19.8 ms now, against 24.4 ms. The changes are the same as on Intel, see
  below.
- **Cold boot on AMD.** Kiln took 68.7 ms in the first series, 3% longer than Firecracker, and takes
  63.8 ms in the second, against 66.1 ms. A change between the two series avoids exits to the VMM
  during the boot of Linux ([decision 0169](decisions/0169-fewer-exits-during-a-linux-boot.md)).
- **Network request latency.** Kiln polls the queues of a network for a short time after a request
  ([decision 0165](decisions/0165-queue-polling-for-networks.md)). Before this change, a request and
  its response took 29.7 µs on Intel, and now take 18.5 µs, against 24.9 µs with Firecracker.
- **Incremental snapshots on Intel.** Kiln took 32.5 ms in the first series and takes 25.8 ms in the
  second. Since a change between the two series, Kiln syncs the files concurrently and writes nearby
  changed pages with one disk request (decisions
  [0164](decisions/0164-concurrent-syncs-of-a-snapshot.md) and
  [0173](decisions/0173-incremental-snapshots-on-cloud-volumes.md)).
- **Memory overhead on Intel.** It rose from 1.11 to 1.21 MiB between the two series, because more
  pages of the program stay mapped. VMs on one host share these pages, and the number of idle guests
  per GiB rose from 13.4 to 14.5. One cause of the latter is that Kiln leaves the holes of a sparse
  kernel image unallocated ([decision 0151](decisions/0151-holes-of-kernel-images.md)).
