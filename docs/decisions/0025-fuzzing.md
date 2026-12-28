# 0025: Fuzzing

**Context.** The guest is hostile, and client requests may be too. Every path that either can reach
needs a fuzz target. Cloud Hypervisor has 27 targets, and its device targets start
the device's threads. Firecracker has a `fuzzing` feature for its devices, but no targets in its
repository.

**Choice.**

- **A target drives a device through its queues and registers**, not through its internal functions.
  Refactoring therefore breaks no target, and the whole path is fuzzed. The driver in
  `fuzz/src/device_session.rs` can do anything with any device: it builds valid descriptor chains as
  well as invalid descriptors and indexes.
- **Only one target uses threads.** A worker can run without a thread, step by step
  (`Worker::stepped`), so the same input produces the same behaviour. This also lets a target detect
  a device that stays busy indefinitely, which with a thread would only look slow.
- **The exception is `machine_state`**, which restores a whole machine from a mutated state and lets
  its guest run briefly. It needs KVM, and `lab/test-scripts/run-fuzzers.sh` reports it as skipped
  if the user has no access. The kernel takes up to 40 ms to release a machine, most of it idle, so
  four processes fuzz this target at once. In the VM of a Mac with an M4, four processes ran 1.4 to
  1.8 times as many inputs as one, in three pairs of runs of 10 seconds. Its inputs have their full
  length from the start, because libFuzzer would take hours to grow them that far. The target never
  mutates the spec in the state, because it runs with full privileges and a spec determines which
  files a machine opens.
- **Failures are not limited to panics.** A read-only disk must not change, nothing may be written
  past the end of a disk, a saved state must be unchanged after a restore, and a spec must be
  unchanged after being written and read back. A state that Kiln accepts must be the state that the
  machine then has.
- **The pinned stable toolchain builds the targets**, with debug assertions and overflow checks.
  Coverage needs no unstable flag. AddressSanitizer does, and would find little: nearly all of Kiln
  is safe Rust, and AddressSanitizer does not track guest memory.
- **The targets are linked with glibc**, unlike the rest of Kiln. libFuzzer looks up functions with
  `dlsym`, which finds none in a static program, so libFuzzer calls address zero. `cfg(fuzzing)`
  disables the check that a build targets musl, and also disables the system call filters, because
  glibc makes different system calls for the same work. The filters are therefore not fuzzed; the
  tests cover them.
- **Only inputs that found a bug are in Git**, in `fuzz/regressions/`, and every test run replays
  them. The rest of the corpus stays on the lab host, because changing a target makes most of its
  corpus worthless.

CI fuzzes each target for 10 seconds. `cargo xtask fuzz` fuzzes for longer and resumes from the
existing corpus.

- **Requests are nearly valid.** Random bytes rarely form a request that a device recognises, so
  each target constructs its own requests and lets the input bytes choose what is wrong with them.

**Proof.** A bug was planted for each target, such as a disk that is one sector too long, a
descriptor chain of more than 4 GiB, and a register that is not saved. The first targets, which
consumed random bytes as they were, found 2 of 9 bugs in 25 seconds each. The current targets find
each bug within 35,000 runs, which takes at most half a minute. A target that finds nothing proves
little until it has been tested this way: `machine_state` missed two of three planted bugs in 5,000
runs. Its inputs were too short to change much, and each choice consumed four bytes. With long
inputs and one-byte choices, it finds two of the three within 300 runs. The third is a sum that
overflows only if a guest's counter is seconds from its end. The bug stops the target when the
target is given such a state, but 15,000 runs did not produce one. A unit test covers that case.

libFuzzer starts with short inputs, and the missing fields of an input are zero. The first variant
of an enumeration should therefore be the most useful valid one, and zero a valid number. `kernel`
missed a forgotten piece of an image in all of six runs of 20 seconds, because short inputs
described invalid images. Since they describe valid ones, each of six runs finds it.

**Found.** A guest could make a snapshot of itself that Kiln refused to restore, by writing a
feature that the device does not have and never requesting it.

`machine_state` found three bugs:

- KVM can abort VM creation with `EINTR` when the process is very busy, and Kiln did not retry.
- Kiln accepted a state whose configuration space differed in fields that a guest cannot write, and
  the guest then saw register values different from those it had before.
- Kiln also accepted a state with too few or too many I/O APIC lines.
