# 0282: Time limit for the readers of snapshot streams

**Context.** During a snapshot or a crash dump to a stream, the VM is paused until the output has
accepted all data. A reader that stays connected but reads nothing kept the VM paused until somebody
noticed ([0098](0098-snapshot-stream-as-http-response.md)). Examples are a pipeline that was
suspended with Ctrl-Z, a program that waits for storage that hangs, and a remote client that has
stopped.

**Choice.** A snapshot or a dump fails if its output accepts no data for 5 minutes. The VM then
resumes, unless it was paused before. Each byte that the output accepts restarts the time, so a
slow reader can still receive a stream of any length.

**Rejected.**

- *A limit of a few seconds.* The reader can wait for a person: `ssh` and `gpg` ask for a passphrase
  while the pipe to them is already full.
- *A limit for the whole stream.* It would depend on the size of the memory and the speed of the
  network, which Kiln does not know.
- *A field of the request.* Nobody has needed another limit so far. A field can be added later.

**Consequences.** A stream to a program that stops reading for longer, such as one that waits for
the next tape, fails. A snapshot in a directory has no such limit.
