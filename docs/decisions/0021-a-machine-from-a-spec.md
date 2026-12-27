# 0021: Building a machine from a spec

**Context.** `kiln run`, the API, restore and fork all need the same thing: a machine described by a
spec. Firecracker and Cloud Hypervisor each have one very large type for this, which also implements
every way of changing the machine.

**Choice.**

- `PausedMachine::new` takes a spec and returns a machine that is ready to boot. `resume` turns it
  into a `RunningMachine`. A machine therefore cannot be asked to do anything that its current state
  does not allow.
- The machine writes the values it chose, such as a network card's address, back into its spec.
  `inspect` can then report them, and a snapshot will include them.
- Anything a machine does on its own, such as a reset, is an event. The machine's owner waits on a
  file descriptor that signals a pending event, along with anything else it is waiting for, and
  decides what happens to the machine.
- **The console, if there is one, has its own thread.** A terminal stopped with Ctrl-S, or a pipe
  that nobody reads, blocks the writer. Workers must never block (decision 0008). Making the file
  non-blocking would also affect the user's shell, which shares it. The guest does not block either:
  up to 1 MiB of its output is buffered, after which the oldest output is discarded.
- Each machine error has its code in `kiln-vmm`, so the command line and the API report the same
  code. The libraries below it have no error codes.
- Workers are started when a device needs one, up to `io.workers`.

**Open.** Pausing a whole machine and saving its state will come with the API and snapshots.
