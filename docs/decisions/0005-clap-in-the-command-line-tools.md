# 0005: `clap` for the command-line tools

**Context.** `xtask` and `kiln` need subcommands, help and completions.

**Choice.** `clap` with its derive feature. The VMM's own crates never depend on it.

**Why.** Every `--help` needs examples, and Kiln needs man pages and shell completions. `clap`
generates all of them from a single definition. Its cost to `kiln` startup time is measured with
the other startup work. If the cost is significant, this decision will be revisited.

**Later.** `kiln completion` and the hidden `kiln man-pages` print the output that `clap_complete`
and `clap_mangen` generate from the same definition. Generation is part of the program rather than
the build, because the set of commands differs between systems and only the program knows its own
set. This adds about 80 KiB to the mapped memory of a VM's process.

**Completion of values.** The scripts of `kiln completion` now ask the program for candidates, with
the feature `unstable-dynamic` of `clap_complete`. Completions therefore include the names of
existing VMs, and always match the installed version. The scripts that `clap_complete` generates
otherwise know only commands and options. The feature may change in any release of `clap_complete`,
but only `completion.rs` uses it. The program grew by 9 KB, and an answer took 2 ms on an Intel
Pentium J5040 server with two VMs.
