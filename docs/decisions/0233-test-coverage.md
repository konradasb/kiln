# 0233: Test coverage

**Context.** Nothing showed which code no test reaches. Most code of the VMM runs only in tests that
boot guests, on a host without a toolchain. Many of its processes do not end normally: tests kill
VMs, seccomp and Landlock confine the threads, a jail changes the root directory and the user, and
forks continue in a copy of the process. By default, an instrumented program writes its counters
only when it exits.

**Choice.** `cargo xtask coverage` runs the existing tests with counters of the compiler
(`-Cinstrument-coverage`), and [publishes](../test-coverage.md) the share of executed lines.

- **Processes map their counters from a file** (`%c` in `LLVM_PROFILE_FILE`, with
  `-runtime-counter-relocation`). The runtime library opens the file before `main`, and a counter is
  in the page cache as soon as it changes. Nothing has to run at the end of the process.
- **All processes of a program share one file** (`%m`). A run of all tests leaves 106 files with
  48 MB.
- **The tests run as usual**, with the script and the environments of `cargo xtask test`. The files
  are readable and writable for all users, because some processes are not root.
- **The lines of tests do not count.** They are nearly all executed. With them, the share would say
  more about the amount of test code than about the crate.
- **The table is not checked against the sources.** A new measurement requires a run of all tests
  with KVM, so a check would fail after every new crate.

**Rejected.**

- *`cargo-llvm-cov`.* It runs the tests on the machine that compiles them. Its commands for other
  cases only replace the two calls of `llvm-profdata` and `llvm-cov`.
- *Counters written on exit.* The numbers would lack all killed processes. A call in `kiln` before
  each possible end would be code for tests in the program.
- *kcov.* It needs no counters, but controls each process with `ptrace` and breakpoints. This
  changes the signals and the timing of VMs and their forks.
- *A minimum share in CI.* It rewards tests that execute lines without checking a result.
- *A badge.* One number hides the reasons for the low shares of some crates.

**Known limits.**

- Programs in the guests, such as `kiln-agent`, are release builds without counters.
- One environment covers only the code for its architecture.
- Two processes can change a counter at the same time, and lose an increment. The number of
  executions is therefore not exact, but an executed line remains executed.
