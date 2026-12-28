# 0059: Opt-in forking

**Context.** A forked child inherits the seccomp filters of the thread that forked it, and a filter
can only become narrower ([0058](0058-a-forked-vm-is-a-forked-process.md)). The parent's control
thread must therefore be allowed everything a child needs to create its machine, and everything the
child's threads do later: creating processes, threads, a KVM VM and an `io_uring`. Decision
[0020](0020-system-calls-of-each-thread.md) denies exactly these to every thread.

**Choice.** A `lifecycle.forkable` field in the spec, off by default. When it is on, the control
thread gets the `ForkingControl` filter. When it is off, the thread keeps the previous filter.
Forking a VM that is not forkable fails with `KILN-E0511`, which explains how to create a forkable
one. A restore can enable the field.

- The `ForkingControl` filter still does not allow opening files, starting programs or making memory
  executable.
- `clone` is allowed with only two sets of flags: those of a musl thread and those of `fork`.
- The Landlock rules are unchanged. They also apply to operations submitted through an `io_uring`,
  so a new ring cannot open files either, and TCP is denied where the kernel supports rules for it.
  Landlock has no rules for UDP, so only the network namespace of a jail prevents UDP through a
  ring. On a host without Landlock, a ring can also open files.

**What a guest gains.** Consider a guest that has taken over a thread of a forkable VM and, through
the memory the threads share, reached the control thread. It can start threads and processes that
are no more privileged than itself. It can also use `io_uring` and the KVM VM-creation interface,
both of which have had vulnerabilities. Operators who run untrusted code and never fork should leave
forking off, which is why nothing enables it automatically.

**Children receive open files and nothing else.** A child closes every file descriptor except the
standard streams, those of the machine it creates and those passed to it. It never returns into the
parent's code, whose values belong to threads that do not exist in the child.

**Rejected.**

- *The wider filter for every VM.* Every VM would give up some security for a feature that few use.
- *A second, unfiltered process that creates children.* It would need either the guest's memory,
  which would make it part of the attack surface exposed to the guest, or a copy of that memory.

**Measured** with a release build on an Intel Pentium J5040 server: a guest with 512 MiB, 380 MiB of
it in use, was forked 12 times in a row. The median pause of the parent was 2.1 ms, the child's
guest was running after 6.2 ms, and an idle child had 2.3 MiB of private memory. These figures are
indicative only: a benchmark follows, and the memory usage can be reduced further.

**Update of 28 December 2026: rings.** The control thread can no longer create an `io_uring`.
Another process creates the rings of forkable VMs ([0214](0214-rings-from-another-process.md)).
