# 0155: Deferred command options

**Context.** The memory overhead of an idle VM grew from 1.09 to 1.29 MiB between 22 and
25 December. The process of a VM is also the command line, and clap built the definition of all
commands with their help texts before it parsed the options of one. The text of every new option
therefore stayed in the memory of every VM: the allocator keeps freed memory for later use, and the
kernel keeps the pages of the stack. Of 372 KiB of heap memory in an idle VM, only 120 KiB were in
use. This memory is private to each process, unlike the program code
([0047](0047-code-that-has-done-its-work.md)).

**Choice.** The options of a command are defined when the command is parsed or its help is printed.
The type `Deferred` in `kiln-command-line` wraps the options of each command, and uses
`Command::defer` of clap.

**Measurements** on an Intel Pentium J5040 server, with interleaved runs of a build without and a
build with the change:

| | Before | After |
|---|---:|---:|
| Heap memory of an idle VM | 372 KiB | 192 KiB |
| Stack of the main thread | 140 KiB | 72 KiB |
| `kiln explain KILN-E0108`, median of 200 runs | 1.38 ms | 1.02 ms |

In the benchmark harness, with 30 runs of each build in separate series, the memory overhead per VM
fell from 1.29 to 1.06 MiB. Firecracker needs 4.82 MiB, and Cloud Hypervisor 9.94 MiB. The startup
time did not change significantly: 6.69 ms before and 6.48 ms (5.68 to 7.05) after.

**Rejected.**

- *`#[command(defer = true)]` of clap.* The doc comment of the type with the options then replaces
  the description of the command in the help.
- *Release of the free heap memory after the start.* `dlmalloc` returns only the end of the heap to
  the kernel, and live allocations are above most of the free memory.
- *Release of the unused stack with `madvise`.* It needs `unsafe` code that depends on the layout of
  the stack, and does not make the commands faster.

**Consequences.** Code that reads the whole definition, such as the generators of the manual pages
and the shell completion, must call `Command::build` first. The help and the manual pages are
unchanged. The shell completion no longer completes a second word after `kiln help`, as in
`kiln help snapshot create`.
