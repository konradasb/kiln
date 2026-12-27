# 0058: Live fork through `fork(2)`

**Context.** A running VM forks into children that share its memory until either side writes to it.
There are two known approaches: a frozen base that parent and children map privately, or write
protection through userfaultfd. The goals are under 10 ms for a guest with 512 MiB, and under 1 MiB
for each child, not counting the memory it writes.

**Choice.** The VM process calls `fork(2)`. Guest memory is private and anonymous
([0028](0028-private-guest-memory.md)), so the kernel shares it with the child automatically,
including its huge pages, and copies 4 KiB when either side writes. No preparation is needed, so a
VM that never forks pays nothing, either at boot or later. Parent and children are equal: each can
fork again.

**Measured** on an Intel Pentium J5040 server (Linux 6.12), with a KVM guest of 512 MiB, all of it
in use, that reads or writes one word in each 4 KiB of 64 MiB. Medians of 10 rounds, taken in turns,
in ms:

| | Parent stopped | Child's guest has run | Child reads 64 MiB | Child writes 64 MiB | Parent writes 64 MiB | Parent, once the child is gone |
|---|---:|---:|---:|---:|---:|---:|
| **`fork(2)`** | **0.55** | 3.8 | 0.55 | 146 | 146 | 0.56 |
| `fork(2)`, parent wrote 64 MiB since its last fork | 3.5 | 4.3 | 0.55 | 144 | 145 | 0.54 |
| `fork(2)`, parent wrote all 512 MiB since its last fork | 20.5 | 24.4 | 41 | 143 | 143 | 46 |
| Frozen memfd, mapped privately | 33 | 34 | 45 | 96 | 93 | 91 |
| Copy into a memfd by three threads | 228 | 233 | 44 | 92 | 0.6 | 0.5 |
| Write protection through userfaultfd | 0.65 | not built | | | 523 | 520 |

- The write columns show the cost of 16,384 page copies: 9 µs each with `fork(2)`, while the other
  side copies too, 6 µs from a memfd and 32 µs through userfaultfd.
- An idle child had a median of 1.2 MiB of private memory, and never more than 1.8 in the first two
  rows. In a single observation, 0.7 MiB of it was present once the child had a VM, and as much
  again after the first write. The requirement of a whole Kiln is not yet known. The 1 MiB goal may
  be missed by a small margin.
- The program that produced these measurements is not in the repository. A benchmark of the
  harness will measure forks of Kiln itself, and only its numbers may be claimed.

**Consequences for the implementation.**

- **The VM is quiesced first**, as for a snapshot. No other thread then holds a lock that the child
  would find locked indefinitely, since only the forking thread survives in the child. The allocator
  is notified of forks (`dlmalloc::enable_alloc_after_fork`).
- **No thread may start or end during a fork.** The standard library takes a global lock for both
  (`stack_overflow::thread_info::LOCK`), and musl unlocks only its own locks in the child. If
  another thread holds this lock during the fork, no thread of the child can start. In a test
  program with two threads that start further threads without a pause, 2 of 1,000 children stalled,
  and 0 of 3,000 without these threads. The threads of a VM process run as long as the VM. The
  integration tests run each fork in a process of its own, because the other tests of a parallel run
  start and end threads.
- **The child creates its own KVM VM.** KVM refuses a VM that belongs to another address space. The
  child restores the state of the quiesced machine into the new VM, as a restore does.
- **The child closes everything that belongs to the parent**: vCPUs with their shared pages, event
  descriptors, rings, taps and sockets. While any of these is open, the parent's VM and its taps
  outlive the parent.
- **All memory must be present.** The kernel drops userfaultfd in a child, and memory that is still
  withheld would read as zeros. A lazily restored VM first receives the rest of its memory.
- **The child inherits the jail, the user, the filters and Landlock**, and cannot open any files.
  The client sends open disks, taps and sockets with its request, as for a snapshot
  ([0050](0050-who-opens-the-files-of-a-snapshot.md)). The control thread's filter will therefore
  allow `fork` and new threads, which it did not before. A guest that took over this thread could
  create processes with no more privileges than the thread itself. In a jail, their number is
  limited.
- **Children share a jail with their parent**, so a family belongs to one tenant. The threat model
  has to state this.
- **A parent that writes heavily between forks loses its huge pages**, and each later fork takes up
  to 20 ms for 512 MiB. To create many children, fork them all at once, or fork from a parent that
  stays paused. [0172](0172-repair-of-huge-pages-after-a-fork.md) repairs the huge pages once the
  children have ended.

**Rejected.**

- *A frozen base in a memfd.* The guest would have to boot in a memfd, which is 56 ms slower, or be
  copied into one, which takes 228 ms. Both sides permanently lose huge pages, since the host has
  none for a memfd. In addition, at the second fork, what the parent wrote since the first is in no
  base: it has to be copied, or bases accumulate.
- *Write protection through userfaultfd.* The parent stops for a similarly short time, but pays
  32 µs for each page it writes, through a thread that must keep up. Children receive their pages
  from this thread one at a time, and share nothing. This approach would allow children to live in
  separate processes, in other jails. If that is requested, a snapshot into a memfd also provides
  it.

**Limits.** A VM whose memory is a memfd, for a vhost-user back end, shares that memory writably
with its children, and therefore cannot fork this way. Such a fork is refused. A host with
`vm.overcommit_memory=2` must have the memory of all children free, even if they never use it.
