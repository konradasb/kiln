# 0150: Waits during a VM start

**Context.** The startup time of `kiln run`, from its `exec` to the first instruction of the guest,
varied in steps of 4 ms, the tick of the host scheduler. A trace of 24 starts on the lab host showed
four waits:

- **The first vCPU waited for the loader, for 4 to 12 ms.** The VMM threads run on two CPUs. Linux
  often placed the new vCPU thread on the CPU of the loader thread. The loader has a time slice of
  12 ms ([0035](0035-long-turns-while-a-vm-starts.md)), so the vCPU did not preempt it, although the
  other CPU was idle. In these starts, Linux moved the waiting thread only at a tick.
- **The first change of a memory slot waited for udev, for 2 to 3 ms.** KVM waits for an SRCU grace
  period, whose callback always runs on CPU 0. The uevent of the new VM causes work for udev, often
  on CPU 0 too ([0108](0108-fork-latency.md)). The main thread made this call before it had started
  the threads for the console and the devices, so nothing overlapped with the wait.
- **The main thread waited for each new thread, for 0.4 ms**, until its seccomp filter was
  installed.
- **`mmap` waited for the loader, for 0.3 to 0.5 ms per call.** The loader reads the kernel into new
  memory. A page fault inside `pread` holds the lock of the whole address space while Linux clears a
  huge page. A page fault in user mode holds only the lock of the mapping.

**Choice.**

- **The loader yields its CPU before each piece of 2 MiB** (`sched_yield`), until the guest waits
  for a piece for the first time. A vCPU thread on the same CPU then runs after about 1 ms, the time
  to load a piece. Afterwards, yields have no benefit: the first vCPU has already run.
- **The calls that change memory slots come last**: the main thread creates the identity page and
  the first vCPU after the devices, and the loader adds the guest memory after it has written the
  tables and the first piece of the kernel.
- **The threads for the console and the devices become ready in the background.** The main thread
  waits only when it needs one, so no device runs in a thread without a filter.
- **The loader writes one byte to each piece of its staging area before it reads a file into it.**

A restore uses the background threads too. Its other steps are unchanged.

**Rejected.**

- *Yields during the complete load.* With 16 guests at once on two CPUs, fewer VMs started per
  second: 14.66 instead of 14.89.
- *`SCHED_IDLE` for the loader until the guest runs.* A vCPU thread would preempt it immediately.
  But without privileges, a thread cannot return to the normal policy.
- *A vCPU thread bound to the CPU of the main thread at first.* It would have to wait for the main
  thread, even if a third CPU is idle.
- *Normal time slices for the loader.* The vCPU would still wait for the next tick, and fewer VMs
  would start per second when many start at once.

**Evidence.** Lab host, 25 December 2026, guests with 1 vCPU, VMMs on two CPUs, interleaved runs of
both builds, medians with 95% intervals:

| | Before | Now |
|---|---:|---:|
| `exec` to the first guest instruction, 50 runs | 10.75 ms (10.18 to 11.55) | 7.00 ms (6.13 to 7.54) |
| The same, 90th percentile | 19.0 ms | 10.5 ms |
| Boot, 50 runs | 116.8 ms (116.4 to 117.8) | 116.9 ms (116.6 to 117.5) |
| Starts per second, 16 guests of 128 MiB at once, 17 runs | 14.89 (14.82 to 14.90) | 14.90 (14.86 to 14.94) |

The boot time does not change significantly. A probable reason, not verified, is that a guest that
starts earlier waits longer for the pieces of its kernel.

**Consequences.** A start still takes up to 2 ms longer if udev occupies CPU 0 at the wrong moment,
or if other processes of the host use the CPUs of the VMM.
