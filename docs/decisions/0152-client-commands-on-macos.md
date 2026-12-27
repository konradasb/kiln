# 0152: Client commands on macOS

**Context.** Commands accept the URL of a VM on another host
([0110](0110-url-of-a-remote-vm-in-commands.md)), but they existed only in the Linux build. A Mac is
a common development machine, and could use only the SDKs.

**Choice.**

- **All commands that work with a remote VM are part of every build**: `start`, `stop`, `pause`,
  `resume`, `rm`, `inspect`, `balloon`, `reclaim`, `resize`, `update`, `device rm`, `console`,
  `exec`, `cp`, `events`, `metrics` and `snapshot create`. `snapshot receive` and `snapshot inspect`
  need only files, and are also included.
- **Commands that require a VM on the same host remain exclusive to Linux.** `kiln --help` on a Mac
  does not list them.
- **A name in place of a URL fails with `KILN-E0302`**, and the message states that VMs run only on
  Linux.
- **The type of local VMs has no values outside Linux.** `BackgroundVm` is an empty type there. The
  commands are therefore the same code on both systems, and the compiler proves that no operation on
  a local VM is reachable.
- **Signals are files on both systems.** Linux has `signalfd`. On macOS, a `kqueue` reports a
  blocked signal, and leaves it pending.

**Rejected.**

- *A separate client program.* It would duplicate the command line, the messages and the
  documentation.
- *A thread that waits for signals with `sigwait` on macOS.* It would consume the signal, so the
  exit status would not show that a signal ended the command.

**Known limits.**

- macOS does not tell a process which signals it ignores ([0141](0141-deferred-signals.md)).
  `snapshot create` therefore does not defer `SIGHUP` there. Otherwise, a closed terminal would
  cancel a command under `nohup`. If the terminal of a command without `nohup` is closed, an
  incomplete snapshot directory remains.

Releases contain the client ([0156](0156-macos-client-in-releases.md)).
