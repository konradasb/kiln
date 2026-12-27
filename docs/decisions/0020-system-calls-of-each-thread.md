# 0020: Per-thread system call filters

**Context.** A guest that compromises a Kiln thread should gain nothing from it. Firecracker and
Cloud Hypervisor both filter system calls per thread type, but their vCPU threads may open files.
Firecracker's device thread may also create an `io_uring`, and operations submitted through a ring
bypass the filter.

**Choice.**

- `kiln-confinement` holds all the rules, for each thread type: `Vcpu`, `Worker` and `Control`. Each
  thread applies its filter before it does any work for a guest.
- Any other system call kills the process with `SIGSYS`. The host's kernel log records the system
  call number (`type=1326`). Failing the call instead would leave a compromised thread running and
  hide mistakes in the rules.
- No filtered thread can open files, start programs or threads, make memory executable, use the
  network or create a ring.
- A disk's ring is created together with the disk, before any guest runs. From then on, the kernel
  allows it to read, write and flush the disk's file, and refuses everything else, including using
  another file or changing these restrictions. Firecracker restricts its rings in the same way. A
  ring is handed on from one driver to the next.
- The filters cannot be disabled, so nobody runs without them, and all tests run with them in place.
- Kiln supports only musl and does not compile for glibc. C libraries make system calls of their
  own. With glibc, a worker was killed for opening a file, which none of our code does and which
  only one of the tests triggered. CI tests what is shipped.

**Cost.** On an Intel Pentium J5040 server, a port access handled by Kiln takes 3.37 µs instead of
3.12 µs (medians of 15 interleaved runs, whose ranges do not overlap). Doorbells and interrupts do
not exit to Kiln. Building a filter takes 55 µs: once for all vCPUs and once for each worker.

**Later.** The thread that loads the guest's boot images has its own rules, `Loader`
(decision 0031).

Landlock is a second layer of defence
([decision 0037](0037-what-threads-may-do-with-paths.md)).

**Open.** An audit of the rules is planned.
