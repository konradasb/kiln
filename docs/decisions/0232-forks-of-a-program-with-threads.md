# 0232: Forks of a program with several threads

**Context.** The file server of a shared directory ([0099](0099-shared-host-directories.md)) and the
ring server of a forkable VM ([0214](0214-rings-from-another-process.md)) are forks of the VM
process. `Vm::new`, `Vm::plan` and `Vm::restore` start them. Both servers allocate memory and write
to the log. A child has only the thread that forked, so a lock that another thread held at that time
is never released in the child. If the allocator does not support forks, the server waits forever,
and the guest or the control thread waits for the server.

`kiln` prepares its allocator, and its logger supports forks. The crates are also libraries, and
other programs select both themselves. The functions were safe, and their documentation did not
mention the requirement.

**Choice.** The functions remain safe, and check the condition at run time.
`kiln_fork::check_threads` succeeds in two cases:

- **The process has one thread.** No other thread can then hold a lock, and only the calling thread
  could start one. The check counts the entries of `/proc/self/task`.
- **The program has called `allow_forks_with_threads`.** This function is `unsafe`. With the call,
  the program guarantees that its allocator and its logger support forks. This is a property of the
  program and not of a single VM, so one call at the start is sufficient.

In all other cases, the start of the server fails before the fork, with an error that names the
function. `kiln` makes the call after it has installed its logger. Its behaviour is unchanged.

`Vm::fork` remains `unsafe`. It has further requirements that no check can cover: no thread may
start or end during the call, and the caller supplies the function that runs in the child.

**Rejected.**

- *A child that allocates nothing.* The ring server could keep its state in arrays of a fixed size.
  The file server could not: it has a table of nodes and open files whose size depends on the guest.
  Both servers would also have to do without the logger and without panics, which allocate too.
- *A test of the allocator in the child,* with a time limit and another attempt. An allocator can
  have several locks, for example one for each size. A successful allocation says nothing about the
  others.
- *Detection of the allocator.* A program cannot query which allocator it was linked with, and the
  same type can support forks or not: `dlmalloc` needs a call at the start of the program.
- *`unsafe` for all functions that create a VM.* Every caller would have to repeat the same
  guarantee, also for a VM without a server.

**Limits.**

- The check does not detect a wrong guarantee.
- A program with several threads that uses the library now has to make the call before it creates a
  VM with a shared directory, hotplug or live forks. All other VMs need no call.
- Without `/proc`, the number of threads is unknown. The call is then necessary in every program.
