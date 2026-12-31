# Memory

```toml
[memory]
size = "1GiB"

[balloon]     # returns unused memory to the host
```

`memory.size` is the memory of the guest, 512 MiB by default. The host provides each page when the
guest first uses it, so a new VM needs far less than its size. Kiln itself needs 1.1 to 1.3 MiB per
VM ([benchmarks](BENCHMARKS.md)). Without a balloon, the guest never gives memory back.

| Goal | Setting | Enforced |
|---|---|---|
| Return unused memory to the host automatically | `balloon = {}` | no |
| Return all free memory now | `kiln reclaim web` | no |
| Take memory from the guest for some time | `kiln balloon web --size 1GiB` | no |
| Give a running guest more memory, and take it back | `memory.max`, `kiln resize web --memory 4GiB` | yes |
| Avoid delays caused by page allocation | [`memory.huge_pages`](#huge-pages), [`memory.prefault`](#prefaulting) | yes |
| Limit the host memory of a VM | [a control group](operations.md#capacity) | yes |

A balloon depends on the cooperation of the guest. A misbehaving guest can use all of its memory, so
plan the host's capacity for the full size of untrusted guests.

## Configuration

The reference lists the [fields of the memory](vm.schema.json#memory) and the
[fields of the balloon](vm.schema.json#balloon).

On the command line, `--memory 1GiB` sets the size, and `--set memory.max=8GiB` any other field.

## Balloon

An empty `[balloon]` table is enough. The guest then reports memory some seconds after it was freed,
and the host reclaims it.

```toml
[balloon]
size = "0B"                  # memory that the guest sets aside; can change while it runs
free_page_reporting = true
deflate_on_oom = true        # the guest takes memory back before it kills a program
```

- **`kiln balloon web`** shows how much memory the guest uses, and `kiln balloon web --size 1GiB`
  makes the guest set 1 GiB aside.
- **`kiln reclaim web`** makes the guest name all of its free memory, and the host discards it. Use
  it before a snapshot or a fork, which are then smaller. It took 28.5 ms for a 1 GiB guest that had
  freed 600 MiB, and reduced the resident memory from 683 MiB to 199 MiB (median of 5 VMs, Intel
  Pentium J5040). The command prints the amount of host memory that it freed.
- **A VM without a balloon** cold-boots 3.7 ms faster.

## Memory hotplug

With `memory.max` in its spec, a VM can receive more memory while it runs:

```console
$ kiln run --detach --name web --kernel vmlinux --memory 1GiB --set memory.max=8GiB
$ kiln resize web --memory 4GiB
```

- **`memory.size` in the spec is the target**, and `memory.size` beside the `state` in `kiln
  inspect` is the current size. The command does not wait for the guest. The event `memory-resized`
  reports that the two are equal, also after a reboot, in which the guest loses the added memory for
  a moment.
- **When the memory shrinks, the guest returns only what it can free**, so it may keep some of it.
  It always keeps the memory that it booted with.
- **`kiln start` of a stopped VM** boots it with its original size, not with the last target.
- **Shrinking can exhaust the guest's kernel memory.** The Linux kernel allocates its own data
  mostly from the boot memory. To free a block, Linux moves programs' pages and files out of it,
  possibly into the boot memory. If they fill the boot memory, the guest can fail to grow again
  (`adding memory failed: -12` in its log), or panic although other memory is free. Shrink a guest
  only as far as its boot memory keeps free space: in a test with 256 MiB of boot memory, a guest
  with 100 MiB in use never failed, and guests with 200 MiB or more sometimes did.
- **A resize during the boot of the guest can crash its kernel.** Linux seems to have a race between
  the addition of memory and the protection of its own code at the end of the boot. The log then
  shows `BUG: unable to handle page fault` in `free_reserved_area`. This was seen with Linux 6.18 on
  2 of 8 virtual hosts under a stress test, and never in 1,327 resizes on an Intel Pentium J5040.
  Resize a guest only after its init process has started. A guest that reboots with more than its
  boot memory receives the rest during the boot, and has the same risk.
- **The limit is enforced.** Memory above the target size is not usable by the guest, whatever it
  does. The exception is a VM with [vhost-user devices](vhost-user.md#limits), whose back ends can
  use it.
- **The step** is 2 MiB for a `max` of up to 1 GiB. For a larger `max`, it is a 512th of it, rounded
  up to the next power of two.
- **The guest needs** `CONFIG_VIRTIO_MEM`. Kiln adds two kernel arguments. If you set
  `boot.arguments` or [boot through firmware](firmware.md#behaviour), add them yourself:
  - `memhp_default_state=online`: the kernels of some distributions, such as Alpine and Amazon
    Linux, otherwise leave the added memory unused;
  - `memory_hotplug.online_policy=auto-movable`: without it, Linux can return hardly any of the
    added memory.

## Shared memory

`memory.shared = true` puts the guest memory in a file in memory that Kiln can share with other
processes. [vhost-user devices](vhost-user.md) need this. The memory of a VM with such a device in
its spec is always shared, so set the field only to [add the first
one](hotplug.md#adding-a-vhost-user-device) to the running VM.

- **The guest is slower,** because the host uses 4 KiB pages for shared memory. With
  `memory.huge_pages = "reserved-2MiB"`, it uses [reserved huge pages](#huge-pages) instead.
- **`lifecycle.forkable` is refused.**
- **`memory.track_changes`** accepts only back ends with a [write log](vhost-user.md#write-log).

## Huge pages

`memory.huge_pages` selects the pages of the host that contain the guest memory:

| Value | Pages | Use |
|---|---|---|
| `transparent`, the default | 2 MiB if the host has free ones, and otherwise 4 KiB | Most guests |
| `off` | 4 KiB | Many idle guests: one with 256 MiB used 64 MiB of the host instead of 71 MiB |
| `reserved-2MiB`, `reserved-1GiB` | Set aside by the administrator | Large guests that need a guarantee |

Pages of 4 KiB cost speed. On an Intel Pentium J5040, a guest with 1 GiB of memory booted in 168 ms
instead of 132 ms, and random reads in 512 MiB took 270 ns instead of 170 ns
([measurements](decisions/0138-huge-pages-and-prefaulting.md)).

**Reserved pages** come from a pool, which must have enough free pages before the VM starts. For
example, a guest with 1 GiB needs 512 pages of 2 MiB:

```console
$ echo 512 | sudo tee /sys/kernel/mm/hugepages/hugepages-2048kB/nr_hugepages
$ kiln run --detach --name web --kernel vmlinux --memory 1GiB \
    --set memory.huge_pages=reserved-2MiB
```

- **Reserve the pages soon after the host has booted.** Later, the host may not have enough
  contiguous memory. The file then contains a smaller number than you wrote. Pages of 1 GiB are
  often available only with the kernel arguments `hugepagesz=1G hugepages=N` of the host.
- **The VM owns its pages until it is removed,** also while it is stopped. If the pool is too small,
  the start fails with [`KILN-E0104`](errors.md#kiln-e0104).
- **`memory.size` must be a multiple of the page size.** Reserved pages cannot be combined with a
  balloon, `memory.max` or `lifecycle.forkable`.
- **A control group does not count them as memory.** `memory.max` of the group then limits only the
  rest. The `hugetlb` controller limits reserved pages, with `hugetlb.2MB.rsvd.max`. Do not use
  `hugetlb.2MB.max`: it takes effect at the first use of a page, and ends a VM that exceeds it.

### Huge pages of clones

The memory that a [clone](forks.md) writes to consists of pages of 4 KiB. Random accesses to a large
amount of such memory are 10 to 13% slower than in the parent
([measurements](decisions/0119-small-pages-after-a-lazy-restore.md)). Linux converts such memory to
huge pages in the background, but scans only 16 MiB every 10 s for the whole host. If clones run for
minutes and use a lot of memory, make the scan faster:

```console
$ cd /sys/kernel/mm/transparent_hugepage/khugepaged
$ echo 0 | sudo tee max_ptes_shared             # keep memory that VMs still share
$ echo 65536 | sudo tee pages_to_scan           # 256 MiB in each scan
$ echo 1000 | sudo tee scan_sleep_millisecs     # one scan per second
```

With these settings, Linux 6.12 in a VM on an Apple M4 converted 200 MiB of a clone within 3 s, for
0.35 s of CPU time ([decision 0157](decisions/0157-huge-pages-of-clones.md)). They apply to all
processes of the host, and last until the next boot. Programs that use their memory sparsely may
then need more of it: a lower `max_ptes_none` prevents this.

A lazily restored VM does not benefit. Restore it with [`--load eager`](snapshots.md#memory-loading)
instead.

## Prefaulting

With `memory.prefault = true`, the host allocates all memory before the guest starts. The guest then
never waits for a page, and a VM fails at the start, not later, if the host has too little memory.
The start takes longer: 309 ms instead of 132 ms for a guest with 1 GiB on the same host.

A balloon would return the free memory at once, so prefaulting requires
`balloon.free_page_reporting = false`.

## Restores

A restore uses the settings of the snapshot, and can override both:

```console
$ kiln snapshot restore web.snapshot --set memory.huge_pages=transparent
```

With reserved pages or prefaulting, the restore reads all memory before the guest runs, as with
[`--load eager`](snapshots.md#memory-loading).

## NUMA

Kiln has no setting for NUMA nodes. Each VM is a process, so `numactl --membind=1 --cpunodebind=1
kiln run …` binds a VM to a node, as does the cpuset of a control group.

## Sharing

VMs share memory in two cases, and only within one tenant
([threat model](threat-model.md#a-family-of-forks-is-one-tenant)):

- [forks](forks.md) share all pages that none of them has written to since the fork;
- VMs restored lazily from one [snapshot](snapshots.md#memory-loading) share the pages that they
  only read.

## API

`PATCH /v1/vms/{vm}` changes the memory of a running VM:

| Field | Effect |
|---|---|
| `memory.size` | [Adds or removes memory](#memory-hotplug), up to `memory.max` |
| `balloon.size` | Sets the size of the [balloon](#balloon) |

## Internals

| Crate | Content |
|---|---|
| [`kiln-memory`](../crates/kiln-memory/README.md) | allocation, layout and access |
| [`kiln-balloon`](../crates/kiln-balloon/README.md) | the virtio-balloon device |
| [`kiln-memory-hotplug`](../crates/kiln-memory-hotplug/README.md) | the virtio-mem device |

Decision records:

- [0028](decisions/0028-private-guest-memory.md): Private, huge-page-backed guest memory by default
- [0083](decisions/0083-balloon.md): Memory balloon
- [0084](decisions/0084-memory-that-grows.md): Memory hotplug
- [0100](decisions/0100-free-page-hinting.md): Free page hinting
- [0119](decisions/0119-small-pages-after-a-lazy-restore.md): Small pages after a lazy restore
- [0138](decisions/0138-huge-pages-and-prefaulting.md): Huge pages and prefaulting
- [0157](decisions/0157-huge-pages-of-clones.md): Huge pages of clones
- [0172](decisions/0172-repair-of-huge-pages-after-a-fork.md): Repair of huge pages after a fork
