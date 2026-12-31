# 0033: Console clients

**Context.** A background VM writes its console output to a file, and there was no way to type into
it. People want to attach a terminal and later detach, and programs want the same through the API.

**Choice.**

- **An HTTP upgrade** on `GET /v1/vms/{vm}/console`, to a protocol named `kiln-console`. The VM
  keeps a single socket, with its existing permissions. After the response, both directions carry raw
  bytes: there is no framing that would require a client library.
- **The connection is handed to the console's own thread**, along with the response that has not yet
  been sent to the client. The API thread is then done with it, so a client that prints or types
  heavily does not delay any request.
- **All clients share one console**, as people share a screen. Each client sees the output produced
  from the moment it attached. `kiln logs` shows earlier output.
- **No client can stall the console.** Up to 256 KiB of output is buffered for a slow client. Beyond
  that, the oldest output is dropped, and a note in its place reports how much. When the VM exits,
  all clients together get half a second to drain the rest.
- **Input is never dropped**, since people paste into terminals. If the guest does not read, the
  client's connection fills up. The clients and the input file take turns, so the Ctrl-C of one
  client arrives while another one pastes a large file.
- **A half-closed connection is treated as closed.** To keep the other direction open, Kiln would
  have to distinguish clients that have left from clients that are merely silent.
- **At most 16 clients**, to bound memory and file usage.

**A halted terminal does not stall clients.** The same thread writes to the terminal of a `kiln run`.
Kiln opens the terminal again in non-blocking mode, with the same buffer as for a client. The mode
of the original open file would also affect the user's shell, which shares the file.

**Known limit.** Kiln writes to a pipe in blocking mode, because output for a program should wait
rather than be dropped. Attached clients stall while the pipe is full. The same applies to a terminal
that Kiln may not open, for example after `su`.

**No other thread waits for a blocked console.** A pager such as `less` stops reading for as long as
its user likes. The thread that serves the API and receives the signals therefore waits at most one
second for the last output of a stopped guest. The following cases differ after this time:

- **A `kiln run` whose guest has stopped by itself** removes the VM, and then waits for the reader,
  as any other program in a pipeline does. SIGTERM, SIGINT, SIGHUP or SIGQUIT ends this wait.
- **A `kiln run` whose VM was killed** exits. So does a `kiln serve` that has no VM any more. The
  output that the reader has not accepted is lost.
- **A process that keeps its VM** continues to write. If the guest starts again, the same task of
  the console thread writes the output of both guests in order. A new thread or task for each start
  would mix the two, and would remain for as long as the reader is stalled.
