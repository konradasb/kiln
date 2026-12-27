# What happens when you fork() a running VM

A KVM guest is a process with some file descriptors and a large private mapping. `fork` has cloned
processes since the first Unix, and it shares private mappings copy-on-write. So what happens if a
VMM calls `fork` while its guest is running?

[`vmfork.c`](vmfork.c) tries it, in 87 lines of C. Its guest is one loop in 16-bit real mode, which
increments a counter in guest memory and writes the counter to an I/O port. After 1,000 rounds, the
program forks. It then runs the guest in both processes:

```console
$ cc -O2 -o vmfork vmfork.c && ./vmfork
parent: 1001, fork() took 0.53 ms
child:  1001 after 1.15 ms
vmfork: child, with the VM of the parent: I/O error
parent: 1002
```

Both guests continue at 1,001, from the same instant, with 512 MiB of memory that nobody copied. The
third line is the first of several problems.

Kiln, our VMM, clones VMs this way. This post is about the distance between the 87 lines and a fork
of a Linux guest with disks and a network: a wait for readers that do not exist, a lock that stalled
2 of 1,000 children, and a second fork that was 20 times slower than the first.

## The case against fork

[A fork() in the road](https://www.microsoft.com/en-us/research/publication/a-fork-in-the-road/)
(HotOS 2019) argues that `fork` should be retired. It is unsafe with threads, a child inherits
everything by default, and it is slow for a process with much memory. A VMM has threads, sensitive
files and more memory than most processes, so we first looked for something else.

The alternatives share the guest memory without `fork`. We measured each in a minimal KVM program,
with a 512 MiB guest that had written to all of its memory. The last column is the time per 4 KiB
page while the VM on the other side writes too:

| Approach | Guest stopped | First write to a shared page |
|---|---:|---:|
| Copy of the memory, three threads | 228 ms | none |
| Guest memory in a memfd, which each VM maps with `MAP_PRIVATE` | 33 ms | 6 µs |
| `userfaultfd` write protection, and a thread that copies pages | 0.65 ms | 32 µs |
| `fork` | 0.55 ms | 9 µs |

The memfd has another disadvantage. Linux does not back a memfd with huge pages by default, so a
guest in a memfd boots 56 ms slower, whether it is ever forked or not. `fork` works with ordinary
anonymous memory, and a VM that never forks pays nothing for the feature.

The paper is right about every one of its problems, though. We had to solve each of them.

## EIO

The error in the output above comes from the child, when it runs the vCPU that it inherited. The
file descriptor is valid, but KVM compares address spaces on every ioctl of a VM or vCPU:

```c
if (kvm->mm != current->mm || kvm->vm_dead)
    return -EIO;
```

A VM translates guest addresses through the page tables of the process that created it. It cannot
follow a fork into another address space. The child therefore needs a new VM, new memory slots at
the same host addresses, and new vCPUs with the registers of the old ones:

```c
if (fork() == 0) {
    struct vm child = create(memory); // KVM_CREATE_VM, slot, vCPU
    ioctl(child.vcpu, KVM_SET_SREGS, &sregs);
    ioctl(child.vcpu, KVM_SET_REGS, &regs);
    ioctl(child.vcpu, KVM_RUN, 0);
}
```

For a Linux guest, the state is longer: MSRs, XSAVE, the local APIC, pending events, the I/O APIC,
the clock and every virtio queue. This is the state that a snapshot contains, so a fork in Kiln is a
snapshot and a restore, with one difference: the memory is already there. Both
use the same code.

One detail of the order matters. KVM may write to guest memory while it saves the state of a vCPU,
so the parent has to save the state before the fork, not after it.

## The second set of page tables

With huge pages, `fork` is cheap. A 512 MiB guest needs only 256 entries, one for each 2 MiB. For
each of them, Linux write-protects the entry in both processes, takes a reference to the page, and
reserves one page of memory for the page table that a later split needs.

But a guest does not run on these page tables. The CPU translates its memory through a second set,
the extended page tables (EPT) of KVM. If those still allowed writes, the guest of the parent would
write into memory that now belongs to the child too. Linux prevents this with an MMU notifier: KVM
learns that the range is changing, and drops its translations.

The guest of the parent then finds its extended page tables empty. We traced `kvm:kvm_page_fault` in
11 forks of an idle Linux guest that had written 200 of its 512 MiB:

| EPT violations | Within 1 ms of running again | Within 5 ms |
|---|---:|---:|
| After a pause and a resume, without a fork | 0 | 0 |
| Parent, after a fork | 130 | 149 |
| Child, after a fork | 130 | 348 |

This cost is not visible in the duration of `fork`. The guest pays it later, one fault at a time. In
the first trace that we took, the median fault needed 3 µs, and the slowest tenth, which includes
the copies of pages, more than 10 µs. About 60 percent of the faults of a child are writes.

## A fork, traced

This is the median of the 11 forks, from the API request to the first instruction of the cloned
guest. `perf` recorded every system call of the host here, which slows everything down. Our
benchmark, which does not use `perf`, measures 4.4 ms on this machine. Read the table for the order
of the steps, not for their durations.

| Time | Process | Step |
|---:|---|---|
| 0.0 ms | parent | receives the request, stops the vCPU and the device threads, saves the state |
| 1.1 ms | parent | calls `fork`, which takes 0.4 ms |
| 2.0 ms | child | `KVM_CREATE_VM`, 0.2 ms |
| 2.2 ms | child | `KVM_SET_USER_MEMORY_REGION`, 3.1 ms |
| 2.3 ms | parent | its guest runs again |
| 5.6 ms | child | `KVM_CREATE_VCPU`, 0.3 ms |
| 5.9 ms | child | starts its threads, installs their seccomp filters, loads the state |
| 9.2 ms | child | `KVM_IOEVENTFD`, 2.6 ms, on another thread than the vCPU |
| 9.3 ms | child | its guest runs |

Two calls stand out. Both only register something, one of them in a VM that is still empty, and both
take longer than `fork`.

### Waiting for nobody

A vCPU can read the memory slots of its VM at any moment, without a lock. KVM protects them with
SRCU: a change installs a new set of slots, and then waits for a grace period, until no reader can
still use the old set. The same applies to interrupt routes and ioeventfds.

In our child, no vCPU exists yet, so the wait has nobody to wait for. It is still a wait, because
the grace period ends with a callback on CPU 0. To see its real duration, we traced 20 more forks
and recorded only the context switches of Kiln and of udev. The first memory slot waited less than
0.1 ms in 9 of them, and between 1.0 and 3.4 ms in 8.

CPU 0 decides which it is. `KVM_CREATE_VM` sends a uevent, and systemd-udevd wakes up to process it.
If it runs on CPU 0, the callback waits. In the slowest forks of a trace that included CPU 0,
systemd-udevd ran there for 98 percent of the wait or more. Our own call, one line earlier, causes
the delay of the next one.

A udev rule could suppress the event, but it would apply to every VMM of the host, and that is not
our decision. Instead, we removed as many of these calls as possible. The first version of a fork
made 26 of them. It now makes 9:

- All interrupt routes are set in one call, instead of one for each device.
- The PCI configuration pages, which are read-only memory slots in Kiln, are mapped when the guest
  first reads them. A cloned guest found its devices long ago, and almost never does.
- The parent keeps its ioeventfds during the pause, because no vCPU can trigger them then.
- The child registers its ioeventfds after its guest has started, as in the last lines of the trace.
  Until then, a notification exits to the VMM, which signals the same eventfd by hand.

From the API request to the running child, the median fell from 7.97 to 4.44 ms.

## Threads

Only the calling thread exists in the child. A lock that another thread held during the fork stays
locked forever, and the best-known victim is `malloc`.

A VMM has a convenient answer. It must be able to stop its vCPUs and device threads anyway, for a
snapshot. If all of them wait at a known point, none of them holds a lock. The allocators of musl
and Kiln also support a fork.

We still found a deadlock. The Rust standard library keeps a global table of thread stacks, to
recognise a stack overflow. Its lock is taken whenever a thread starts or ends. In a stress test in
which two threads started further threads without a pause, 2 of 1,000 children stalled at their
first new thread. Without the two threads, 0 of 3,000 did. The rule in Kiln is therefore stricter
than "all threads are at rest": no thread may start or end during a fork.

## File descriptors

The child inherits the vCPUs, the tap device, the disks and the API socket of its parent. This is
more than untidy. A VM of KVM lives until its last file descriptor is closed, and so does a tap
device. A forgotten descriptor in a clone keeps the network of a deleted parent alive.

`O_CLOEXEC` does not help without an `exec`. We do not close the files that we know, because
somebody will add another one. The child gets a list of the files to keep, sorts it, and calls
`close_range` for every gap in between. A file that is missing from the list breaks the first test.
A file that is missing from a list of files to close would break nothing, until it does.

## The second fork

Agents and test runners fork the same parent repeatedly, and the parent works in between. Then the
second fork is much slower than the first. [`hugefork.c`](hugefork.c) shows it without a VM:

```console
$ cc -O2 -o hugefork hugefork.c && ./hugefork
first fork:                      0.46 ms
after the parent wrote to all:   8.46 ms
after MADV_COLLAPSE:             0.45 ms
```

When a process writes to a huge page that it shares with a child, Linux does not copy 2 MiB. It
splits the entry into 512 small ones and copies 4 KiB. For the write, this is the right choice. But
the entries stay split when the child has ended, and the next `fork` has to copy each of them:

| 512 MiB of memory | `fork` |
|---|---:|
| Huge pages | 0.50 ms (0.47 to 0.56) |
| The parent wrote one byte to each 2 MiB while a child existed | 3.70 ms (3.62 to 3.84) |
| The parent wrote to every page while a child existed | 10.4 ms (7.3 to 12.0) |
| The same, after `MADV_COLLAPSE` | 0.48 ms (0.44 to 0.52) |

*Medians of 11 rounds, with the range.*

One byte per 2 MiB is enough for a slowdown by a factor of seven.

`khugepaged` would repair this at some point, but not before the next fork. Kiln does it itself with
`madvise(MADV_COLLAPSE)`, which copies 512 small pages into a new huge one, at 0.9 ms for each. Two
details made this harder than one call:

- **It must not run while a child shares the memory.** The parent would get a private copy of all
  2 MiB, and the sharing would be lost. Bit 56 of an entry in `/proc/self/pagemap` says whether a
  page is mapped exclusively. Kiln checks it 0.1 s after a fork, and then less and less often.
- **On Linux 6.12, it fails with `EINVAL` if all 512 entries are read-only.** After another fork,
  they are, until the parent writes to the range again.

The repair uses about a tenth of one CPU. In a test with 258 MiB in huge pages, the second fork,
3 s after the end of the first child, took 6.9 ms instead of 23.4 ms from the API request.

## The disk

The guest of the child continues with the page cache and the mounted file system of its parent. If
its disk is newer or older than its memory by one block, the file system is corrupt. The disk has to
be forked at the same instant.

The disks of a forkable VM have an overlay for the writes. A fork freezes this overlay as a
read-only layer, and puts a new, empty overlay on top for the parent and for each child. This is a
matter of a few new files, and we thought we were done.

Then we ran it with a guest that writes all the time, on a SATA disk. The median stop of the guest
was 31 ms, and the longest of 36 was 1.8 s. The frozen layer has to be durable before anything is
built on top of it, and the time that a disk needs for this has no upper bound.

But who needs the durability? Not the fork: if the host loses power, all VMs are gone, whatever is
on the disk. Only a guest that has asked for a flush was promised something. So the fork no longer
waits. A second forked process, without a VM, calls `fdatasync` on the frozen layer, while the
guests are already running. It holds the write end of a pipe. A flush request of a guest completes
only after the message in the pipe. If the pipe closes without a message, because the process died,
the flush fails, and the guest learns that its data is not safe.

The median stop is now 3.6 ms, and the longest of 36 is 12.9 ms.

## Two guests with one identity

After the fork, two kernels have the same random number generator in the same state. Without
countermeasures, both generate the same TLS keys and the same UUIDs.

There is an established mechanism for this. The VM generation ID is a number in guest memory that
changes with every clone, and an interrupt announces the change. Linux has reseeded its generator on
this interrupt since 5.18. In Kiln, the page is not part of the guest memory but a read-only slot of
its own, so a clone gets a new one without a copy, and no guest can forge what its programs see.

This is not a complete solution, and none exists in the VMM:

- Between the first instruction of the clone and the interrupt handler, the old state is still in
  use.
- A generator in user space, such as that of a language runtime or of a TLS library, does not know
  about the interrupt. Linux 6.13 and later offer `/dev/vmclock0`, which a program can map to detect
  the change, but few libraries use it.
- A key that is already in memory is in every clone. Load secrets after the fork.

## What did not work

After a resume, a child takes hundreds of page faults until it can answer a request. We tried to do
that work in advance, for a child that is created paused and resumed later. The table shows the time
from the resume until the guest answered on vsock:

| Preparation of a paused child | Without | With | CPU time per child |
|---|---:|---:|---:|
| Copy the pages that an earlier child wrote (`MADV_POPULATE_WRITE`) | 8.3 ms | 4.3 ms | 0.8 ms |
| The same, and map all pages that it touched (`KVM_PRE_FAULT_MEMORY`) | 7.3 ms | 2.6 ms | 1.6 ms |
| Map all huge pages, without knowledge of an earlier child | 7.3 ms | 6.1 ms | 5.5 ms |

The first two rows look excellent, and we rejected both. They need a recording of what an earlier
child did. That recording must be in memory that all children of a VM can write to, so one
compromised VMM process could influence its siblings. The last row needs no recording, and costs
more CPU time than it saves.

We also have no number below 1 ms for a new child, and do not expect one on a stock kernel. The
87-line program, which has one vCPU and no devices, needs 1.2 ms from the fork to the first output
of its child, or 2 ms if KVM also emulates the interrupt controller. Kiln needs 4.4 ms from the API
request, so there is still something to gain. If you cannot wait that long, fork in advance: a
paused child runs 0.7 ms after the request.

## What a fork cannot do

- **Leave the host.** Parent and children share physical memory. For another host, take a
  [snapshot](../snapshots.md).
- **Separate tenants.** The family shares memory, a user ID and a jail. Shared pages are also a
  side channel: a write to one takes longer. All members must belong to one tenant.
- **Keep connections.** Two guests cannot continue one TCP connection. The parent keeps its
  connections, and those of a child break.
- **Promise memory.** Every child can write to all of its pages at some point. The host has to
  handle that moment. With `vm.overcommit_memory=2`, Linux refuses a fork if the memory of all
  children is not available up front.

## Numbers on a server

Everything above was measured on a small machine, an Intel Pentium J5040 with 4 cores and Linux
6.12, because problems are easier to see there. On an AWS `m7i.metal-24xl` (Intel Xeon Platinum
8488C, Linux 6.12, guests with 512 MiB, medians of 30 runs):

- The first child runs 3.2 ms after the start of the command `kiln fork`, including the command.
- The last of ten children runs after 23.3 ms.
- A paused child runs 0.41 ms after the request to resume it.
- An idle child costs 2.7 MiB of host memory.

The [results](../benchmarks/aws-intel.md) list every metric with its interval, also those in which
another VMM is faster.

## Try it

The two C programs need only a compiler, and `vmfork` also needs `/dev/kvm` on x86-64. For a Linux
guest, take the kernel and the disk image of the [quick start](../../README.md#quick-start):

```bash
kiln run --detach --name agent --kernel guest/vmlinux --vsock cid=3 \
  --disk path=guest/rootfs.ext4,overlay=agent.overlay --set lifecycle.forkable=true
kiln exec agent -- sh -c 'echo prepared once > /run/state'
kiln fork --count 10 agent
kiln exec agent-7 -- cat /run/state
```

The last command prints `prepared once`, from a file that was never on a disk.

The decision records contain the measurements in full, with the alternatives that we rejected: the
[choice of fork](../decisions/0058-a-forked-vm-is-a-forked-process.md), its
[latency](../decisions/0108-fork-latency.md), the
[disks](../decisions/0064-a-fork-does-not-wait-for-the-storage.md) and the
[huge pages](../decisions/0172-repair-of-huge-pages-after-a-fork.md). The code of the fork is in
[`forking.rs`](../../crates/kiln-vmm/src/machine/forking.rs) and
[`process.rs`](../../crates/kiln-fork/src/process.rs). If we got something wrong about the kernel,
please [tell us](https://github.com/konradasb/kiln/discussions).
