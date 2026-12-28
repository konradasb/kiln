# 0071: Advance preparation of per-VM resources in the server

**Context.** After [0070](0070-a-restore-reads-the-working-set-ahead.md), a 512 MiB guest was
running 8.3 ms after the restore request. With Firecracker it took 4.7 ms. A trace of system calls
and scheduler activity showed where the time went:

- **udev, 3 ms.** Linux notifies userspace of each new VM. A udev process then handles the event,
  and tends to take the CPU that Kiln has just vacated. Kiln gives up the CPU immediately, because
  KVM blocks briefly when a VM is given memory. In most runs, Kiln did not get the CPU back until
  udev had finished.
- **Threads, 1.7 ms.** Four threads were started in sequence, each only after the previous one was
  confined.
- **The loader, 1.4 ms.** It read the working set ahead concurrently, on one of the two CPUs, and
  held the address space lock, which the main thread also needed.
- **Interrupt routes, 0.6 ms.** KVM accepts only complete routing tables, and received eleven.

**Choice.**

- **`kiln serve` prepares resources before it accepts requests** (since
  [0217](0217-api-socket-before-the-preparation.md), while it already accepts them): an empty VM,
  the console thread and the first device thread. None of them depends on the VM spec. If this
  preparation fails, `kiln serve` still serves requests, and a client that asks for a VM is told why
  it cannot be created.
- **Every other command creates the VM first**, so that udev is busy while Kiln is still opening
  files.
- **Threads initialise in parallel.** The vCPU threads start before the devices are created. Kiln
  waits for all threads before the guest runs, since each must be confined by then. It also waits
  for them if device creation fails. These threads never hold the last reference to a device,
  because dropping it may require a system call that they are not allowed to make.
- **Read-ahead begins when the guest starts running.**
- **A device's interrupt routes are set in a single operation.**

The first vCPU no longer uses `KVM_PRE_FAULT_MEMORY`, because nothing has been read yet when the
guest starts. Without it, the guest responded just as quickly, and a vCPU thread is allowed one
system call fewer.

**Rejected.**

- *Starting the first vCPU thread in advance as well.* It would save little now that nothing waits
  for that thread alone.
- *Long time slices ([0035](0035-long-turns-while-a-vm-starts.md)) for the loader only, or for no
  thread.* Neither was measurably better.
- *A system call filter that searches a tree.* It loaded in 0.17 ms rather than 0.25 ms, but the
  restore was no faster.

**Impact on benchmarks.** Work done before the request does not count towards restore time. That is
correct for users who keep processes ready, but it would hide a cost from everyone else. A second
metric therefore measures the time from process start until the restored guest responds. The harness
also now gives each VMM 100 ms before it requests the restore. Previously, it sent the request as
soon as the socket existed, so the measurement included part of process startup.

**Costs.** A `kiln serve` process with no VM has two more threads and holds an empty VM in KVM.

**Update of 25 December 2026: the filter tree is still rejected.** The larger waits of a VM start
are gone ([0150](0150-waits-during-a-vm-start.md)), so the filter was measured again. The tree also
had a shorter form for system calls without conditions. A test ran both filters for every system
call and found no difference in their decisions. All values are medians on the lab host.

| | Chain | Tree |
|---|---:|---:|
| Installation of the filter of a worker, 200 runs | 299 µs | 162 µs |
| VMM startup, 50 runs | 6.5 ms (6.1 to 7.3) | 6.7 ms (6.1 to 7.0) |
| Cold boot with 512 MiB, 50 runs | 114.6 ms (114.3 to 115.3) | 114.1 ms (113.2 to 115.0) |
| 16 guests of 128 MiB at once, 18 runs | 15.36 VMs/s | 15.41 VMs/s |

The threads install their filters in parallel with other work, so a user would not notice the
difference. About 100 lines of hand-written BPF in the security boundary are not justified by it.
