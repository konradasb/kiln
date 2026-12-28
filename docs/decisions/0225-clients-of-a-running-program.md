# 0225: Clients of a running program

**Context.** `kiln run IMAGE` attaches the terminal to the program of the image, once and at its
start ([0200](0200-oci-images.md)). A program that was started with `--detach` had no input, and
only `kiln logs` showed its output. Docker has `docker attach` for this purpose, with keys that
detach without ending the program.

The guest agent, which is the init process of such a guest, starts the program and has the other
ends of its pipes or of its terminal. The host has only the console log.

**Choice.** `kiln attach NAME` connects the terminal to the running program over vsock, with the
messages of `kiln exec`.

- **The console log keeps the output while nobody is attached.** It has a limit on the host, and
  exists already. The agent also writes the output to the console while a client is attached, so
  `kiln logs` is complete. A client receives only new output. The agent has no buffer of its own.
- **One client at a time.** A second one is refused with a clear error. `kiln logs --follow` shows
  the output to any number of readers. The agent waits up to 1 s for the previous client to leave,
  because it can learn of the closed connection after the new request.
- **The client that starts the program cannot be replaced.** `kiln run IMAGE` removes its VM when
  its connection ends, so another client must not take the connection over.
- **A client that reads nothing is detached after 5 s.** The program would otherwise wait for a
  forgotten terminal or a lost SSH connection. The limit is shorter than the 10 s of `kiln stop`,
  because the agent does not notice the power button while it waits for a client. In the foreground,
  the program still waits, because the client has the only copy of the output.
- **`--interactive` and `--terminal` prepare the input at the creation of the VM**, as in Docker. By
  default, a program in the background reads the end of its input at once, as before. With
  `--interactive`, a pipe stays open between clients, and with `--terminal`, a terminal does.
- **The size of the terminal is that of the last client**, and 80 × 24 characters before the first
  one.
- **Ctrl-] detaches, as in `kiln console`.** The keys of Docker, Ctrl-P Ctrl-Q, delay each Ctrl-P,
  which recalls the previous command in a shell. Without a terminal in the guest, Ctrl-C
  detaches.
- **A client cannot end the program by accident.** Signals to `kiln attach` only detach, and the end
  of its input is not forwarded. `docker attach` forwards signals by default, so Ctrl-C stops the
  container. `kiln stop` and `kiln exec` can end the program. With a terminal, Ctrl-C is a key of
  the program.
- **The exit code is that of the program**, or 0 after a detach.
- **The protocol has a new request**, `attach_running`, and the agent answers with the properties of
  the program: whether it has a terminal, and whether it accepts input. The client needs both before
  it changes the mode of its terminal. The request `attach` stays as it is, because older hosts use
  it.
- **An older agent refuses the unknown request**, and the client reports that the agent is too old.
  The agent is in the initramfs of the VM, so a running VM and its snapshots keep the older one. The
  configuration for a program without input stays the same, so an older agent accepts it.
- **After a restore or a fork, clients can attach to the new VM.** The connection of the original VM
  does not exist there, and its place is free.

**Consequences for the host.** The guest is untrusted. The client uses the existing reader, which
refuses messages of more than 64 KiB, and stops reading while the terminal is busy. The answer to
the request has the time limit of the connection. No process of the host stores output for a later
client, apart from the console log.

**Rejected.**

- *Input over the serial console.* `kiln console` could provide it without a change of the protocol.
  The console has no separate stream for errors and no size, and cannot report the exit code.
- *Several clients.* Each one would need a buffer in the guest, or could delay the others. The size
  of the terminal would be ambiguous.
- *A new client that replaces the previous one.* It would end `kiln run IMAGE`, and two scripts
  could detach each other without a message.
- *The last output for a new client.* The agent would need a buffer. `kiln logs` prints this output,
  and a shell prints its prompt after Enter.

**Known limits.**

- The input of a running VM cannot be changed. A VM that was created without `--interactive` or
  `--terminal` never accepts input.
- `kiln image spec` has neither option, so programs of VMs from the API have no input.
- A guest that is not from a container image has no main program. `kiln console` attaches to its
  console.
