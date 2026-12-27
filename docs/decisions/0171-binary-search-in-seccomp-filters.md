# 0171: Binary search in seccomp filters

**Context.** Every thread of a VM installs a seccomp filter at its start. A trace of a restore
showed three installations. The guest cannot run before all of them are in place. On the lab host,
one installation took 0.36 ms, measured with the function tracer of Linux 6.12:

| Step in the kernel | Time |
|---|---:|
| Execution of the filter once for each system call number, to find those that are always allowed | 0.14 to 0.17 ms |
| Compilation into machine code | 0.09 to 0.14 ms |
| Conversion and allocation | 0.04 ms |

The filters came from the crate `seccompiler`. It compares the number of the call with each allowed
number in turn, so a forbidden number passes all comparisons.

**Choice.** `kiln-confinement` generates the filter programs itself, as a binary search in the
ranges of numbers with the same decision. The rules have not changed.

- **A decision without arguments takes at most 11 instructions** for every kind of thread. The
  programs have 104 to 348 instructions.
- **The conditions on arguments follow the search.** They are compared in the order of the rules, so
  `KVM_RUN` is still the first request of a vCPU thread.
- **The tests execute the programs.** An interpreter runs the filter of every kind of thread with
  each call number up to 1,023 and with all argument values that occur in the rules, and compares
  the decision with the rules. A property test does the same with random rules.
- **`seccompiler` still installs the program**, because `kiln-confinement` contains no `unsafe`
  code.

**Evidence.** Lab host (Intel Pentium J5040, Linux 6.12), 26 December 2026, guests with 1 vCPU and
512 MiB, VMMs on two CPUs, interleaved runs, medians with 95% intervals:

| | Before | Now |
|---|---:|---:|
| Restore to running, 159 runs | 4.11 ms (4.05 to 4.22) | 3.37 ms (3.31 to 3.43) |
| Restore to answering on vsock, 159 runs | 8.45 ms (8.29 to 8.67) | 7.66 ms (7.47 to 7.87) |
| `create`, 60 runs | 0.90 ms (0.88 to 0.92) | 0.90 ms (0.86 to 0.92) |
| `start` directly after `create`, 60 runs | 2.59 ms (2.35 to 2.83) | 2.04 ms (1.86 to 2.19) |
| Boot, 189 runs | 114.5 ms (114.3 to 114.8) | 114.2 ms (113.8 to 114.5) |

`create` does not change, because its response does not wait for a filter
([0095](0095-work-deferred-until-after-the-create-response.md)).

**Rejected.**

- *A search tree over the filters of `seccompiler`, one for each group of calls.* An earlier trial
  reduced the installation only from 0.25 to 0.17 ms.
- *One filter for all threads.* It would allow each thread the calls of all others
  ([0020](0020-system-calls-of-each-thread.md)).
- *Fewer return instructions, shared by all decisions.* The programs would be shorter, but the jumps
  to them could exceed the limit of 255 instructions.
