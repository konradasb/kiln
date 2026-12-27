# 0095: Work deferred until after the create response

**Context.** `create` took 5.75 ms, compared with 1.26 ms for Firecracker and 1.58 ms for Cloud
Hypervisor. The other two only store the configuration in that call, and create the VM in `boot`,
which takes them 20 ms. Kiln creates the VM in `create`, so that an invalid spec, a missing file or
a missing permission is reported there. A trace of system calls and scheduler activity on an Intel
Pentium J5040 server showed where the time went:

- **KVM.** A memory slot takes 0.11 to 0.16 ms, and every PCI device has one for its configuration
  space. The first vCPU takes 0.46 ms.
- **Confinement.** Each seccomp filter takes 0.3 to 0.5 ms to install, and `create` waited for three
  threads.
- **The address space lock.** The main thread waited 0.35 to 0.5 ms for the lock while the loader
  thread wrote to guest memory.
- **Preemption.** A new thread took the CPU from the main thread for 0.5 to 0.8 ms when it woke.

**Choice.** `create` still reports every error in the spec and its files. All other work moves out
of the call.

- **More work before the request.** In addition to the resources of
  [0071](0071-a-server-makes-ready-what-every-vm-needs.md), `kiln serve` prepares the first vCPU,
  the PCI bus with four slots, the description of the host CPU, and the threads of the loader and
  the first vCPU.
- **More work after the response.** The loader checks the kernel, the initramfs and the arguments,
  and then waits. Once the response is sent, the loader writes to guest memory, the vCPU threads
  start, and all threads are confined, including the control thread.
- **No guest runs before all threads are confined.** `start` waits for that. If a thread cannot be
  confined, `start` fails, and so does every later attempt.
- **`kiln run` does not wait.** It has no client to answer, so its loader does all its work at once.
  With the wait, a cold boot took 3 to 4 ms longer.
- **A restore uses the prepared VM, but not the prepared threads.** With them, the guest answered
  after 10.1 ms instead of 9.0 ms (medians of 60 runs). The cause is not known. Unequal time slices
  ([0035](0035-long-turns-while-a-vm-starts.md)) do not explain it: the restore was as slow when the
  main thread had long ones too.

**Rejected.**

- *Creating the VM in `boot`*, as the others do. `create` would be faster still, but errors would
  appear one call later, and the sum of the two calls would not change.
- *Long time slices for the prepared threads, without the wait.* A thread that woke still took the
  CPU from the main thread before the response was sent.

**Impact on benchmarks.** The harness now gives each VMM 100 ms before it sends `create`, as it
already did before a restore. Previously, `create` included part of the process startup. Work done
in advance would otherwise be hidden, so two metrics are new: the sum of `create` and `boot`, and
the time from process start until the guest is started.

**Costs.**

- `boot` takes longer if it follows `create` at once, because it waits for the deferred work.
- A `kiln serve` process with no VM has two more threads.
- A restore that is requested as soon as `kiln serve` starts takes 1.4 ms longer until the guest
  answers (14.3 ms, previously 12.9 ms, medians of 48 runs), because the preparation comes first.
  The update below removes this cost.
- The control thread is confined a moment after the response to `create`. Until then, it can still
  open files. No guest code has run by that time.

**Update of 25 December 2026: preparation in two steps.** `kiln snapshot restore` starts a process
and sends its request at once, so it always waited for the whole preparation, including the boot
threads that a restore does not use.

- **Before the API socket exists, `kiln serve` creates only the VM with its first vCPU and the PCI
  bus.** Both a boot and a restore need them.
- **The threads and the description of the host CPU follow after 5 ms without a request,** or at the
  start of a `create` from a spec, whichever is first. A restore that arrives sooner creates only
  what it needs.
- **The guest answers 15.0 ms after the start of `kiln snapshot restore`, instead of 17.1 ms**
  (medians of 200 interleaved runs; 95% intervals 14.9 to 15.9 ms and 17.1 to 17.2 ms; 256 MiB
  guest, Intel Pentium J5040, snapshot on a tmpfs). A boot that is requested at the start of the
  process takes as long as before (8.8 ms until the guest is started), and so does `create` in an
  idle process (1.2 ms).
- **Not chosen: the second step directly after the creation of the socket.** The process then
  accepted connections 1.1 ms sooner, but a restore was not faster, because its request still waited
  for the second step.

**Update of 26 December 2026: program code mapped in advance.** A trace of one `create` call showed
22 page faults in program code that had not run before. Each of them maps 64 KiB of the program.

- **The loader thread maps the whole program** (`MADV_POPULATE_READ`) in the second step of the
  preparation, if the process has been idle for 5 ms. If a request waits, Linux maps the code on
  demand as before.
- **`create` takes 1.27 ms instead of 1.42 ms** (medians of 175 interleaved runs; 95% intervals 1.26
  to 1.29 ms and 1.40 to 1.44 ms; 512 MiB guest, Intel Pentium J5040, both builds in release mode).
- **Cost:** the page tables of an idle `kiln serve` process map the whole program. The loader thread
  unmaps it 2 s after the start of the VM, as before
  ([0047](0047-code-that-has-done-its-work.md)).

**Update of 26 December 2026: devices and vCPUs.** They are also created after the response
([0168](0168-assembly-after-the-create-response.md)).

**Update of 27 December 2026: kernel check.** The control thread checks the boot files instead of the
loader ([0205](0205-kernel-check-on-the-control-thread.md)).
