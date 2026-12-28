# 0108: Fork latency

**Context.** Vers advertises new Linux machines in less than 0.5 ms with its Burst product. Vers
describes the base of the product as "a custom hypervisor and KVM kernel layer", so it does not run
on the KVM of a stock kernel. The published fork latency of Kiln is 7.62 ms, measured from the start
of the `kiln fork` command. This record answers three questions: how much of that time is the
command, what the rest is, and whether Kiln needs a target below 1 ms.

**Profile.** The start of the command is not the main cost: from the API request, with all files
ready, the child ran after 7.97 ms. This is not less than with the command, because here the parent
had been idle for 100 ms, and the CPUs had lowered their clock. All times in this record are medians
on an Intel Pentium J5040 server, for a guest that has used 200 of its 512 MiB. A trace of the KVM
calls and of the scheduler showed the reason:

- **KVM waits for an SRCU grace period** whenever a memory slot, an interrupt route or an ioeventfd
  changes, because a vCPU may still use the old set. A fork made 26 such calls: 10 in the parent
  and 16 in the child.
- **The callback that ends this wait runs on CPU 0.** `KVM_CREATE_VM` sends a uevent, and udev then
  keeps CPU 0 busy for about 2.5 ms. In 7 of 8 traced forks, calls of the child waited for 0.8 to
  2.8 ms in total for that reason.
- **`fork(2)` takes 0.75 ms** on a CPU at full speed, and 2.1 ms on a CPU that was idle, because the
  `schedutil` governor raises the clock only after a while.

**Choice.** A fork makes 17 fewer of these calls, and the guest waits for 5 fewer of the remaining
ones:

- **The parent keeps its ioeventfds during the pause.** No vCPU can trigger them then.
- **A restored or forked VM maps a PCI configuration page on the first read**, and not in advance as
  a new VM does ([0029](0029-configuration-spaces-as-memory.md)). Its guest found all devices long
  ago.
- **All interrupt routes are set in one call.** So far, there was one for each device and one for
  the I/O APIC.
- **The ioeventfds of a child are added once its guest runs.** Until then, a notification of a
  driver exits to the VMM, which signals the same event. A child that stays paused gets them as soon
  as the client has its response. A VM that reads its working set ahead
  ([0070](0070-a-restore-reads-the-working-set-ahead.md)) gets them before its guest runs. The main
  thread, the loader and the vCPU would otherwise compete for processors: a restored guest then ran
  after 5.39 ms instead of 4.73 ms.

30 interleaved forks with each build, in the benchmark harness:

| From the API request, ms | Before | Now |
|---|---:|---:|
| Child running | 7.97 (7.17 to 8.70) | 4.44 (4.39 to 4.47) |
| Child answering on vsock | 11.62 (10.88 to 12.50) | 8.32 (8.25 to 8.60) |

Restores did not change significantly. The guest ran after 4.58 ms (4.47 to 4.78) before and 4.77 ms
(4.50 to 5.09) now, in 80 interleaved runs of each build.

**No target below 1 ms for a fork on demand.** On this host, a stock kernel does not allow one. KVM
refuses a VM that belongs to another address space, so the child must create its own VM, vCPUs and
memory slots. A minimal program that does only that, `docs/blog/vmfork.c`, runs its child 1.2 ms
after the call of `fork`, and 2.0 ms with the interrupt controller of KVM (medians of 30 forks, 1
vCPU, 512 MiB, no devices). The goal of 10 ms from the start of the command stays.

**Most of the remaining time is spent in Kiln, not in KVM.** The first version of this record
concluded the opposite from the prototype of [0058](0058-a-forked-vm-is-a-forked-process.md), whose
child ran after 3.8 ms. In a trace of 20 forks, a child of Kiln ran 4.8 ms after `fork` (median, 3.7
to 9.2):

- about 1 ms from `fork` to `KVM_CREATE_VM`;
- 2.5 to 3 ms after the creation of the vCPU, for threads, seccomp filters and device state.

On an AWS `m7i.metal-24xl` (Intel), the time is spread over many short steps. The table shows a
trace of 9 forks with the VMM on two CPUs, for an idle guest with 512 MiB (medians). The trace
itself slows the fork down.

| Step | Time, ms |
|---|---:|
| Kiln: pause of the VM, and its state | 0.54 |
| Linux: `fork` | 0.26 |
| Kiln: start of the child | 0.20 |
| KVM: new VM | 0.13 |
| KVM: guest memory | 0.27 |
| KVM: vCPU, and its preparation by Kiln | 0.20 |
| Kiln: threads, seccomp filters and devices | 0.97 |

The last step contains four threads, which install one filter each in 0.08 ms. No call in it takes
more than 0.1 ms except the waits for these threads.

**A pool of paused children is the answer for clients that need less.** `kiln fork --paused` creates
children in advance, and `kiln resume` starts the guest of one. The harness measures both forms:

| From the API request, ms | Running | Answering on vsock |
|---|---:|---:|
| New child, fork request | 4.48 (4.36 to 4.54) | 8.32 (8.24 to 8.92) |
| Paused child, resume request | 0.72 (0.70 to 0.76) | 6.04 (5.73 to 6.34) |

A paused child costs what an idle one does, and its state is that of the moment of the fork.

**Rejected.**

- *A pool of empty VMs for children*, as `kiln serve` has one for its first VM
  ([0071](0071-a-server-makes-ready-what-every-vm-needs.md)). A child cannot use a VM that its
  parent created.
- *Preparation of the guest memory in paused children.* After a resume, the guest takes about 650
  EPT violations until it answers on vsock. About 400 of them are writes, most of which copy a page.
  A prototype copied the pages that an earlier child had written (`MADV_POPULATE_WRITE`), or mapped
  pages for the guest (`KVM_PRE_FAULT_MEMORY`), before the resume. The table shows medians of 30 or
  40 interleaved resumes per variant, for an idle guest with 512 MiB. The client was a Python
  script, so the times are not comparable with those above.

  | Preparation | Answering without, ms | Answering with, ms | CPU time per child, ms |
  |---|---:|---:|---:|
  | Written pages copied | 8.31 | 4.29 | 0.8 |
  | Written pages copied, all pages of a fault trace mapped | 7.34 | 2.60 | 1.6 |
  | All huge pages mapped, without a recording | 7.34 | 6.08 | 5.5 |

  The large gains require a recording from an earlier child. The seccomp filter of a child forbids
  `openat`, so the child cannot read its own page table. The recording would need the dirty log of
  KVM, which slows the recorded guest down. It would also need memory that all children of a VM can
  write, which weakens the isolation between them. A pool from a single `kiln fork` would have no
  recording at all. Each paused child would use 0.6 MiB more memory. The variant without a recording
  costs more CPU time than it saves.
- *A udev rule that ignores the uevents of KVM.* It would apply to all VMMs of the host.

**Consequences.** The first configuration space access of a
restored guest to each device exits to the VMM.
