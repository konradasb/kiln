# 0287: Resumption of event streams

**Context.** The event stream of [0040](0040-vm-event-stream.md) can end although the VM still
exists. The process of a VM closes the streams of slow clients
([0281](0281-many-clients-of-the-api.md)), and a gateway may close a connection after a time
without events. `kiln events` connected again in this case. The SDKs did not:

- The iterators for Rust, Python and Go ended as if the VM had been deleted.
- The iterator for TypeScript requested the VM after the end of a remote stream, and failed if the
  VM still existed.
- All four failed if the connection was cut within an HTTP chunk or a TLS record.

A server with 40 event streams refuses another one with status 503 and `KILN-E0104`. No SDK repeated
such a request.

**Choice.** The SDKs for Rust, Go, Python and TypeScript follow the same rules.

- **After the end of a connection, the iterator requests the events after the last one** with
  `Last-Event-ID`. This request also checks the VM, so no other one is necessary.
- **The iterator ends when the VM no longer exists.** The server reports `KILN-E0302`, or no
  process listens on the socket.
- **Each attempt follows a pause.** The first pause takes 100 ms, and each further one twice as
  long, up to 5 s. After a stream that has lasted for 5 s, the next pause takes 100 ms again. A
  server that accepts and closes each connection thus causes no busy loop.
- **The error of the fifth consecutive failed attempt is final.** Another attempt cannot fix a
  refused access token, a cancellation or an invalid event, so these errors are final at once.
- **A remote VM can also end without a report.** `kiln expose` ends with the process of its VM, and
  a gateway may accept connections for a VM without a process and close them. If the fifth attempt
  fails because the connection was refused or closed, the iterator ends without an error.
- **The first request is repeated only after `KILN-E0104`**, up to four times within 2 s and within
  the time limit of the client. Other errors, such as a wrong name, are reported at once.
- **The server refuses the events of a deleted VM** with `KILN-E0302` once the client has received
  all of them. Previously, it sent an empty stream until the end of its process.

**No SDK repeats another request after `KILN-E0104`.** The code has many causes. A fork that runs out
of memory reports it too, and may have paused the VM or created files by then. The client cannot
distinguish this from a request that the server has refused because 16 others wait for a pause. Reads
of the VM and its metrics have no such limit.

**Rejected.**

- *An error at the end of each connection.* Every program would need the same loop, and has to know
  the last event and the meaning of each error.
- *Attempts without a limit.* A program would wait forever for a remote host that no longer exists.
- *An error for a remote VM whose connections are closed or refused.* Each deletion of a VM behind
  `kiln expose` would then look like a failure.
- *A new error code for a full server.* Older clients know only `KILN-E0104`.

**Consequences.**

- A restart of a gateway that takes longer than about 3 s ends the iterators of its clients without
  an error. A program that needs certainty requests the VM afterwards.
- The iterator of a local VM ends at least 100 ms after the process of the VM.
- If the VM discards events during an interruption, the iterator returns an event of type `missed`.
