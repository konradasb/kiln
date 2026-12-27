# 0141: Deferred signals in commands that write snapshots or remove VMs

`kiln snapshot create` creates the files of the snapshot, because the VM process cannot open files.
Ctrl-C ended the command at once. The VM process then noticed the disconnect and cancelled the
snapshot, but the incomplete directory remained. In 10 cancellations it contained between 20 and
202 MiB. The Go, Python and TypeScript SDKs removed the files. The Rust SDK, which the command uses,
had no cancellation.

## Decision

- **The Rust SDK cancels requests when a file becomes readable** (`Client::with_cancellation`). The
  client polls this file together with its connection. A pipe, an `eventfd` and a `signalfd` are
  suitable files, so the SDK needs no type of its own, no thread and no async runtime.
- **`snapshot create`, `receive` and `record` block SIGINT, SIGTERM and SIGHUP**, and pass a
  `signalfd` as this file. After a signal, the request fails, and the files are removed on the
  normal error path.
- **The signal remains pending, and ends the process when it is unblocked.** The shell therefore
  sees a process that a signal has terminated, and stops a script or a loop as usual.
- **Ignored signals remain ignored.** A `signalfd` also reports a blocked signal that the process
  ignores. The commands exclude these signals, which `/proc/self/status` lists. Otherwise, the end
  of a terminal would cancel a snapshot under `nohup`.
- **`snapshot merge` and `disk merge` block the signals too.** They copy the data in the process of
  the command, and check for a signal before each 64 MiB and before the snapshot is complete.
- **`run` and `serve` also leave ignored signals ignored.** They receive SIGHUP with a `signalfd` to
  shut the guest down, and without the exclusion, the end of the terminal ended the VM of `nohup
  kiln run`.
- **The client checks for a cancellation before each read**, not only when it has to wait. The
  connection to a remote VM can be faster than the local disk, and the client would then never wait.
- **TCP connections are established in non-blocking mode.** An address without a host would
  otherwise block the command for about two minutes, during which it could not react to Ctrl-C.
- **`kiln rm` blocks the signals during the removal of each background VM.** The VM process ends
  before the command removes the directory. An interruption between these steps left the directory,
  and `kiln ps` then listed the VM as failed. After a signal, the command completes the current VM
  and does not remove the others.

`kiln snapshot create VM -` does not block signals. It creates no files, and its end closes the
connection.

## Alternatives

- **A signal handler that removes the files.** It needs global state, and `unsafe` code to install
  it. It would also have to distinguish the directory of the command from an existing one.
- **A thread that waits for the signal, removes the directory and exits.** It would race with the
  completion of the snapshot, and could remove a complete one.
- **Files without names (`O_TMPFILE`) that are linked at the end.** Nothing would remain even after
  SIGKILL. A crash between the links would leave an incomplete directory, some file systems do not
  support such files, and progress would not be visible in the directory.

## Limits

- After SIGKILL or a power failure, the incomplete directory remains. A restore refuses it.
- After SIGKILL of `kiln rm`, `kiln ps` can still list the VM as failed. `kiln rm` removes it then.
- If the VM process does not respond, `kiln rm` reacts to Ctrl-C only after its time limits: 30 s
  for the response and 10 s for the end of the process.
- The resolution of a host name cannot be cancelled.
