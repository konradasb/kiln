# 0199: Size limits for guest data

**Context.** The guest determines how much a copy or a command sends to the host. A copy from a guest
could fill the filesystem of the host. The functions of the SDKs that return the output of a command
kept all of it in memory, so a guest could exhaust the memory of the host. Two of the example
applications contained their own writers with a limit.

**Choice.**

- **Copies have an optional maximum size:** `kiln cp --max-size`, `with_max_copy_size` in Rust,
  `WithMaxCopySize` in Go, `max_size` in Python, and `maxSize` in TypeScript. There is no default,
  because a copy of a large disk image or a data set is common, and a filesystem has its own limits.
- **Each file, directory and link in a copied directory counts as 4 KiB,** in addition to the content
  of the files. A guest could otherwise use all inodes with empty files. The first entry does not
  count, so a single file may have exactly the maximum size. Data counts even if a later file replaces
  it, so the limit also applies to the amount of transferred data.
- **Output in memory has a default maximum of 16 MiB,** for the standard output and the standard error
  together. This applies to `GuestAgent::run`, `Cmd.Output`, `Cmd.CombinedOutput`, `Agent.run` in
  Python and `Agent.run` in TypeScript. A limit without a default protects only programs whose authors
  know the problem. 16 MiB leaves room for build logs and JSON documents, and 100 parallel commands
  need at most 1.6 GiB of host memory for their output.
- **Output that goes to a stream or a file has an optional maximum,** with the same name as for output
  in memory. In Rust, the caller receives each piece of the output, and counts it itself.
- **The host enforces the limits,** because the agent is as untrusted as the rest of the guest. When a
  limit is exceeded, the host closes the connection, and the agent then kills the command.
- **The error is separate from others:** `KILN-E0910` in the command line and in Go, `CopyTooLarge`
  and `OutputTooLarge` in Rust, and `CopyTooLargeError` and `OutputTooLargeError` in Python and
  TypeScript. The caller receives the output up to the limit. A partial copy remains, as after any
  other error.

**Rejected.**

- *Truncation without an error,* like `head`. A program would process an incomplete result as a
  complete one.
- *A maximum in the request, which the agent enforces.* A malicious guest ignores it, and agents of
  earlier releases do not know it.
- *A separate maximum for the number of entries.* Most callers would not set it, and empty files would
  remain a gap.
- *The default of `execFile` in Node.js, 1 MiB.* Build logs and JSON documents are often larger. The
  error would affect many correct programs.
- *A default for copies.* No value suits both a report of 1 KiB and a disk image of 10 GiB.
- *Limits for `kiln exec`.* Its output goes to a file, a pipe or a terminal, for which the shell has
  tools such as `head -c`.

**Consequence.** Programs that collect more than 16 MiB of output now receive an error. They have to
set a higher maximum, or read the output as a stream.
