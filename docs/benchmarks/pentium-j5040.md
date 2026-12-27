# Benchmarks on a Pentium J5040

Results on a small and slow machine, with builds of 24 and 25 December 2026.
[BENCHMARKS.md](../BENCHMARKS.md) contains the method and the current results on servers.

## Host

Intel Pentium Silver J5040 at 2.0 GHz with 4 cores, 32 GB of RAM, a SATA SSD (Crucial
MX500), Debian 13 with Linux 6.12.122. The processor is small and slow, and the machine also runs
other services. Expect different numbers, and perhaps different winners, on other hardware. The CPU
frequency follows the load (`schedutil`), as it does for the other services.

## Results, 24 December 2026

The other VMMs are Firecracker 1.19.0 and Cloud Hypervisor 55.0. Clone density was measured on
25 December. Later changes made disks, networks and concurrent launches faster, so these results are
older than those of the servers.

### Boot, memory and density

Raw data:
[`2026-12-24-pentium-j5040-boot-snapshot-fork.json`](2026-12-24-pentium-j5040-boot-snapshot-fork.json)

| Metric | Kiln | Firecracker | Cloud Hypervisor |
|---|---:|---:|---:|
| Cold boot, ms | 118.2<br>117.1 to 119.0 | 118.5<br>117.6 to 119.6 | 147.3<br>145.4 to 156.7 |
| VMM startup, ms | **11.22**<br>8.11 to 15.76 | 21.31<br>21.19 to 22.63 | 29.48<br>28.82 to 30.04 |
| Memory overhead per VM, MiB | **1.28**<br>1.28 to 1.29 | 4.82<br>2.85 to 4.83 | 9.94<br>9.94 to 9.94 |
| Density: idle 128 MiB guests in 1 GiB, guests | **14.47**<br>14.45 to 14.48 | 14.01<br>13.98 to 14.04 | 13.26<br>13.24 to 13.27 |
| Concurrent launch: 16 guests of 128 MiB, VMs/s | 14.81<br>14.77 to 14.85 | 14.90<br>14.84 to 15.02 | 12.51<br>12.45 to 12.56 |

### Live fork, 512 MiB

Raw data:
[`2026-12-24-pentium-j5040-boot-snapshot-fork.json`](2026-12-24-pentium-j5040-boot-snapshot-fork.json).
Neither Firecracker nor Cloud Hypervisor supports live fork.

| Metric | Kiln | Goal |
|---|---:|---:|
| Command to child running, ms | 6.91<br>6.17 to 8.06 | under 10 |
| Command to child answering on vsock, ms | 12.63<br>12.35 to 13.23 | |
| Command to 10 children running, ms | 42.06<br>40.80 to 44.14 | |
| API request to child running, ms | 4.41<br>4.35 to 4.49 | |
| API request to child answering on vsock, ms | 8.25<br>8.15 to 8.53 | |
| Resume request to paused child running, ms | 0.72<br>0.70 to 0.75 | |
| Resume request to paused child answering on vsock, ms | 6.10<br>5.75 to 6.23 | |
| Private memory of an idle child, excluding guest memory, MiB | 0.39<br>0.39 to 0.39 | under 1 |
| Page tables of an idle child, MiB | 0.61<br>0.60 to 0.61 | |
| Guest memory written by an idle child, MiB | 0.93<br>0.93 to 0.94 | |
| Total host memory per idle child, with 10 children, MiB | 2.53<br>2.53 to 2.54 | |

### Clone density: 50 clones of an idle 1 GiB guest

Raw data: [`2026-12-25-clone-density.json`](2026-12-25-clone-density.json).
All clones are of one guest, have answered once, and are idle.

| Metric | Kiln, forked | Kiln, restored | Firecracker, restored | Cloud Hypervisor, restored |
|---|---:|---:|---:|---:|
| Total host memory, MiB | 111.8<br>111.4 to 112.1 | **133.0**<br>132.6 to 133.2 | 305.4<br>304.0 to 307.3 | 337.2<br>335.0 to 339.5 |
| Private memory per clone, MiB | 1.38<br>1.38 to 1.39 | **1.71**<br>1.71 to 1.72 | 5.28<br>5.25 to 5.31 | 5.71<br>5.67 to 5.76 |
| Total PSS, MiB | 162.7<br>162.3 to 163.8 | **97.1**<br>96.9 to 97.6 | 279.2<br>277.6 to 280.9 | 303.8<br>301.9 to 306.4 |
| Total RSS, MiB | 4,792<br>4,791 to 4,792 | **631.8**<br>627.8 to 634.8 | 1,015<br>1,008 to 1,020 | 1,203<br>1,199 to 1,207 |

Bold compares only the restored clones, because neither Firecracker nor Cloud Hypervisor supports
live fork. The total host memory includes kernel memory such as page tables. It excludes the memory
that exists once for all clones: the page cache of the snapshot, or the parent of the fork.

### API calls

Raw data:
[`2026-12-24-pentium-j5040-network-block-api.json`](2026-12-24-pentium-j5040-network-block-api.json)

| Metric | Kiln | Firecracker | Cloud Hypervisor |
|---|---:|---:|---:|
| API: create, ms | 1.69<br>1.47 to 1.91 | 1.74<br>1.67 to 1.82 | **1.11**<br>1.05 to 1.14 |
| API: boot, ms | **1.71**<br>1.50 to 2.05 | 24.15<br>24.03 to 24.45 | 23.52<br>22.88 to 24.34 |
| API: create and boot, ms | **3.49**<br>3.09 to 3.73 | 25.89<br>25.75 to 26.23 | 24.72<br>23.94 to 25.47 |
| API: pause, ms | **0.23**<br>0.22 to 0.24 | 0.28<br>0.27 to 0.30 | 1.51<br>1.48 to 1.58 |
| API: resume, ms | **0.11**<br>0.11 to 0.12 | 0.26<br>0.24 to 0.28 | 1.30<br>1.30 to 1.31 |
| API: VMM start to guest started, ms | **12.02**<br>11.38 to 12.40 | 26.27<br>25.92 to 27.66 | 32.14<br>31.50 to 34.66 |

Kiln creates the VM in `create`, and reports an invalid spec or a missing file there. The other VMMs
only store the configuration, and create the VM in `boot`. The sum of the two calls is therefore the
fair comparison. "VMM start to guest started" also includes the work that a VMM does before its
first request.

### Snapshots, 512 MiB

Raw data:
[`2026-12-24-pentium-j5040-boot-snapshot-fork.json`](2026-12-24-pentium-j5040-boot-snapshot-fork.json)

| Metric | Kiln | Firecracker | Cloud Hypervisor |
|---|---:|---:|---:|
| API: snapshot, 512 MiB, ms | **244.6**<br>231.1 to 260.0 | 2,467<br>2,444 to 4,615 | 357.4<br>353.3 to 368.5 |
| Snapshot create, 512 MiB, ms | **244.9**<br>231.5 to 260.4 | 2,471<br>2,451 to 4,623 | 2,467<br>2,446 to 3,296 |
| Restore to running, 512 MiB, ms | **4.87**<br>4.42 to 5.43 | 5.99<br>5.77 to 6.49 | 10.04<br>9.58 to 12.44 |
| Restore to answering on vsock, 512 MiB, ms | **8.49**<br>8.15 to 9.11 | 15.97<br>13.41 to 17.33 | 19.04<br>17.33 to 21.29 |
| VMM start to restored guest answering, 512 MiB, ms | **13.90**<br>13.25 to 14.36 | 16.19<br>15.13 to 18.32 | 25.50<br>21.63 to 27.47 |
| Guest pause for a snapshot, 512 MiB, ms | **8.36**<br>8.13 to 8.95 | 2,481<br>2,455 to 4,473 | 362.7<br>360.2 to 381.7 |
| Incremental snapshot create, idle guest, ms | 43.85<br>35.62 to 50.68 | 41.99<br>39.36 to 46.54 | |
| Memory for each of 10 restored guests, MiB | **3.67**<br>2.91 to 4.28 | 7.40<br>6.65 to 7.57 | 7.73<br>7.25 to 8.27 |

### Snapshots, 4 GiB

Raw data:
[`2026-12-24-pentium-j5040-snapshot-4096.json`](2026-12-24-pentium-j5040-snapshot-4096.json).
The guest has only booted, so most of its memory was never used.

| Metric | Kiln | Firecracker | Cloud Hypervisor |
|---|---:|---:|---:|
| API: snapshot, 4 GiB, ms | **511.3**<br>491.8 to 538.5 | 23,536<br>21,894 to 23,942 | 3,387<br>3,366 to 3,432 |
| Snapshot create, 4 GiB, ms | **511.8**<br>492.2 to 538.9 | 23,540<br>21,906 to 23,942 | 23,828<br>23,094 to 24,144 |
| Restore to running, 4 GiB, ms | **4.99**<br>4.54 to 5.41 | 6.15<br>5.80 to 8.94 | 11.86<br>11.01 to 12.54 |
| Restore to answering on vsock, 4 GiB, ms | **8.57**<br>8.33 to 9.42 | 16.65<br>15.74 to 17.58 | 20.73<br>19.60 to 23.79 |
| VMM start to restored guest answering, 4 GiB, ms | **13.88**<br>13.15 to 14.31 | 16.89<br>15.23 to 18.17 | 25.20<br>24.08 to 26.71 |

### Network and disk

Raw data:
[`2026-12-24-pentium-j5040-network-block-api.json`](2026-12-24-pentium-j5040-network-block-api.json).
Firecracker runs with `--enable-pci` here, as its guide recommends.

| Metric | Kiln | Firecracker | Cloud Hypervisor |
|---|---:|---:|---:|
| Network: TCP, guest to host, Gbit/s | 13.58<br>13.45 to 13.64 | 13.60<br>13.39 to 13.75 | 11.72<br>11.55 to 11.78 |
| Network: TCP, host to guest, Gbit/s | 22.35<br>21.71 to 22.77 | 22.18<br>21.21 to 22.79 | 16.07<br>15.78 to 17.27 |
| Network: TCP request and response, µs | **57.75**<br>57.57 to 58.02 | 59.14<br>59.04 to 59.43 | 66.59<br>66.32 to 67.13 |
| Block: 4k random read, QD1, IOPS | 24,115<br>23,438 to 25,086 | **33,356**<br>32,921 to 33,776 | 17,967<br>16,652 to 19,572 |
| Block: 4k random write, QD1, IOPS | 18,616<br>17,961 to 20,442 | **32,515**<br>32,298 to 32,771 | 20,186<br>18,867 to 20,412 |
| Block: 4k random read, QD32, IOPS | 100,599<br>74,113 to 102,171 | 97,967<br>96,551 to 99,043 | **114,182**<br>113,365 to 116,382 |
| Block: 4k random write, QD32, IOPS | 94,403<br>79,958 to 99,341 | 97,030<br>96,151 to 98,494 | **113,923**<br>113,464 to 116,420 |
| Block: 1M sequential read, MiB/s | 3,907<br>3,781 to 4,219 | 3,356<br>3,332 to 3,372 | 4,232<br>4,073 to 4,265 |
| Block: 1M sequential write, MiB/s | 1,053<br>995.0 to 1,173 | **1,704**<br>1,641 to 1,747 | 1,458<br>1,242 to 1,555 |

### Shared directories

Raw data: [`2026-12-25-shared-directories.json`](2026-12-25-shared-directories.json).
Measured on 25 December. Cloud Hypervisor uses `virtiofsd`
1.15.0. Firecracker has no shared directories.

| Metric | Kiln | Cloud Hypervisor |
|---|---:|---:|
| 4k random read, QD1, IOPS | **44,576**<br>44,254 to 44,835 | 25,477<br>25,323 to 25,635 |
| 4k random write, QD1, IOPS | **42,454**<br>42,073 to 42,577 | 24,667<br>24,388 to 24,906 |
| 4k random read, QD32, IOPS | **147,718**<br>146,782 to 149,355 | 82,315<br>81,260 to 82,937 |
| 4k random write, QD32, IOPS | **140,344**<br>139,905 to 141,458 | 75,090<br>73,899 to 75,695 |
| 1M sequential read, MiB/s | **3,337**<br>3,297 to 3,353 | 2,707<br>2,693 to 2,726 |
| 1M sequential write, MiB/s | **2,342**<br>2,332 to 2,348 | 703.3<br>702.6 to 703.3 |

## Analysis

**Boot, memory and density**

- **Kiln's VMM starts in half the time of Firecracker's, but the cold boots are level.** The guest
  starts running while its kernel is still being loaded, and then waits for parts of it ([decision
  0031](../decisions/0031-start-before-all-is-loaded.md)). Linux itself takes most of a cold boot.
  In the series of 22 and 23 December, Kiln was 2.1 to 4.5 ms faster.
- **Kiln's startup time falls in steps of 4 ms**, the host's scheduler tick: 8, 12, 16 or 20 ms. The
  cause of the wait is unknown. The median therefore varies between series.
- **Kiln fits 3.3% more guests than Firecracker into the same memory**, because it omits the zeros
  of a kernel image that the guest does not request.
- **Concurrent launches are level with Firecracker.** Its median is 0.6% better, and the intervals
  overlap. Both VMMs spend most of the time on the same work: clearing memory, copying the kernel
  and running Linux in the guest.
- **Most of the difference in memory overhead comes from unmapped code** ([decision
  0047](../decisions/0047-code-that-has-done-its-work.md)). VMs share that code, so the gain per VM
  is smaller with many VMs, as the density shows.
- **Firecracker's memory overhead is bimodal**, at 2.85 and 4.83 MiB. The difference is consistent
  with a transparent huge page backing one of its mappings.

**Live fork and clones**

- **Live fork meets both of its goals.** One of the 30 runs took longer than 10 ms (11.1 ms), and
  the measured time includes the start of the command. The memory goal excludes page tables: with
  them, a child has 1.0 MiB. Linux keeps 4 KiB of page tables for each 2 MiB that the guest uses, so
  they grow with the guest and not with Kiln.
- **Fifty restored clones of a 1 GiB guest need 133 MiB with Kiln**, 56% less than with Firecracker
  and 61% less than with Cloud Hypervisor. Forked clones need 112 MiB, or 2.2 MiB each.
- **The total RSS is not a measure of the cost of clones.** It counts a shared page once for each
  process. Forked clones have by far the largest RSS, because a fork copies the page tables and so
  maps all pages of the parent. They need the least memory.
- **A snapshot of a guest that is not idle makes its clones larger.** In the series of 24 December,
  the harness saved the guest directly after its first answer. The restored clones then needed 138
  to 334 MiB with Kiln, and varied by a similar amount with the other VMMs, because each clone did
  the pending work of the guest kernel. After one idle second, all 30 runs are between 132 and 134
  MiB.

**Snapshots and restores**

- **A guest restored by Kiln runs 1.1 ms sooner than one restored by Firecracker, and answers in 53%
  of the time.** Before the restore request, Kiln creates an empty VM and its threads. After the
  request, it maps the snapshot ([decision
  0069](../decisions/0069-a-snapshot-is-mapped-as-memory.md)) and reads ahead the guest's initial
  working set ([decision 0070](../decisions/0070-a-restore-reads-the-working-set-ahead.md)).
- **Measured from the start of the process, Kiln is 2.3 ms faster than Firecracker.** The intervals
  do not overlap here, but they did in the series of 23 December.
- **PCI does not make Firecracker restore faster**, so the restore benchmarks use its default. In a
  separate series ([raw data](2026-12-23-snapshot-firecracker-pci.json)), Firecracker's
  guest with PCI answered after 17.0 ms, and Kiln's after 8.6.
- **The pause before the restore request changes the ranking.** An earlier series sent the request
  as soon as the VMM accepted requests. Firecracker's guest then ran after 4.7 ms, and Kiln's,
  without the advance preparation, after 8.3.
- **Ten guests restored from one snapshot need half as much memory** with Kiln as with the others:
  3.7 MiB each. Pages that they only read are held once, in the page cache.
- **A snapshot pauses Kiln's guest for 8.4 ms**, and the longest of 30 pauses was 15.8 ms. Kiln
  copies the memory while the guest runs ([decision
  0107](../decisions/0107-live-memory-copy-for-snapshots.md)). Firecracker and Cloud Hypervisor save
  only a paused guest. Firecracker's guest waits until the files are on disk, and Cloud Hypervisor's
  until they are in the page cache. The guest has written 200 MiB of random data to its memory.
- **Incremental snapshots are level** with those of Firecracker, where the feature is in preview.
- **Durable snapshots are disk-bound.** Kiln omits zeros, so it writes about 50 MiB for a freshly
  booted 512 MiB guest. The others write all of guest memory, including zeros. At 4 GiB they
  therefore take almost 24 s here, and Kiln takes 0.5 s. For a guest that has filled its
  memory, Kiln's lead would be much smaller.
- **Restore time hardly depends on guest size**, because all three VMMs load memory on demand. The
  snapshot was in the page cache.

**API calls**

- **`create` and `boot` together take 3.5 ms with Kiln and 25 to 26 ms with the others.** Kiln
  prepares part of the VM before the request. The others spend most of the time in `boot`. `create`
  alone is level with Firecracker, and 0.6 ms slower than Cloud Hypervisor, because Kiln creates the
  VM in that call.
- **Measured from the start of the process, Kiln's guest starts in 46% of the time of Firecracker**
  and 37% of that of Cloud Hypervisor.

**Network and disk**

- **Kiln and Firecracker are level on TCP throughput**, and both are ahead of Cloud Hypervisor. Kiln
  answers a request 1.4 µs (2%) sooner than Firecracker. These results have PCI enabled, which is
  not Firecracker's default. In an earlier series without PCI, Firecracker's host-to-guest
  throughput was 15.4 Gbit/s instead of 22.3 (30 runs).
- **Kiln leads in no disk benchmark.** At QD1, Firecracker does 38% more reads and 75% more writes.
  It also writes 1 MiB blocks 62% faster. At QD32, Kiln is level with Firecracker, and Cloud
  Hypervisor does 14% more reads and 21% more writes than Kiln. Reads of 1 MiB are
  level with Cloud Hypervisor, and 16% faster than with Firecracker.
- **Kiln's disk performance varies from run to run**, as the wide intervals at QD32
  show.
