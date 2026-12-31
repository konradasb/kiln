# 0220: Rust library for memory servers and disk servers

**Context.** The Go SDK has libraries for memory servers
([0079](0079-the-go-library-for-memory-servers.md)) and disk servers
([0160](0160-the-go-library-for-disk-servers.md)). Authors of servers in Rust had only the messages,
in `kiln-memory-protocol` and `kiln-disk-protocol`. The servers in these crates exist for tests.
They handle one request at a time, and do not check the client.

**Choice.** The crate `kiln-content-server` has the modules `memory` and `disk`, with the same
features as the Go libraries. The caller implements a trait with a function that fetches one part.

- **One crate for both servers.** They share the listener, the connection, the order of the fetches
  and the threads. Two crates would need a third one with a public API for these parts.
- **The code of Kiln, not a second implementation.** The messages come from the protocol crates, and
  the transport from `kiln-message-socket`, which gained a method that sends a file.
  `kiln-unix-socket` creates the listening socket. It replaces the socket of a killed server, and
  only the user of the server can connect.
- **Not in the protocol crates.** Kiln depends on them, and needs neither the threads nor the
  policy of a server. Their test servers remain, because tests of Kiln need servers that violate the
  protocol.
- **Not in `kiln-sdk`.** A server does not control VMs, and needs none of the dependencies of the
  SDK.
- **Threads, no async runtime.** Each connection has one thread that waits with `poll`. Fetches
  block in threads that are reused.
- **A trait instead of functions in a struct.** Optional functions have default implementations, and
  all functions share the state of the caller without further reference counts.
- **`Cancellation` in place of Go's context.** It has a file descriptor, so a fetch can wait for a
  socket and for the cancellation with one `poll`.
- **Ownership in place of a release function.** `Chunk::file` takes any type with a file descriptor,
  and drops it when Kiln no longer needs the file. The entry of a cache can thus unlock itself.

**Limits for each client.** One process serves many VMs, so a client can use only a limited part of
its resources:

- Each client receives its own descriptor of the cache file, for reading only. A shared descriptor
  would also share the status flags, such as `O_DIRECT`. `Image::new` removes the write permissions
  of the group and of others, since a process could otherwise open the file for writing through
  `/proc`.
- The file of a chunk is opened again for reading if the caller has it open for writing.
- At most 64 files are open for a client, even if it requests a larger window.
- A memory has at most 67,108,864 chunks, as the protocol specifies for the pieces of a disk. The
  queue stores consecutive chunks as ranges, so a short message cannot allocate much memory.
- While a client does not receive messages, the server does not process its requests. After 1024
  unsent reports, further failures have no text of their own.
- A process can have at most 64 connections to a disk server, or 256 to a memory server, by default.
  The next section contains the reasons.
- The VMs of an image take turns: each has its own list of wanted pieces, and each fetch serves the
  next VM. With one common list, a VM that requests the whole disk would delay the reads of the
  others beyond their timeout.
- A panic of the caller's function becomes the error of the fetch. Otherwise the guest would wait
  until its timeout.

**Limit of connections.** Each connection uses open files of the server. Without a limit, one VM
process could use all of them, and then the fetches for other VMs would fail too.

- **The limit applies to each process,** which the kernel identifies (`SO_PEERCRED`). A process that
  reaches the limit does not affect others. A limit for all connections together would protect the
  fetches, but one process could use it up and lock out new VMs, with fewer connections than before.
- **A limit for each user was rejected.** VMs that run as the same user would lock each other out.
- **The default is 256 connections.** A VM needs one for its memory, one for each disk, and one for
  each layer of a disk until the layer is complete. A program can also open the connections of many
  VMs and pass them to Kiln, for the memory or for a disk that it adds to a running VM. The kernel
  then reports this program as the peer. After a restart of the disk server, one helper process
  connects such disks again, for the VM and all of its forks. The first default of the disk server,
  64, was too low for such programs and families.
- **A process outside the PID namespace of the server has no limit.** The kernel reports the ID 0
  for all such processes, so they would share one limit.
- **A process that can create others can exceed the limit.** Kiln's system call filter permits this
  to few threads, such as the control thread of a forkable VM. The caller must limit the number of
  processes of such a VM.
- **The identification uses `nix`,** which Kiln already contains. `rustix` represents a process ID
  as a number that is not zero, and thus has no valid value for a process outside the namespace.

**Rejected.**

- *An async interface.* It would require a runtime, or a choice between several. An async program
  can run the server in a thread, and block on its own runtime in `fetch`.
- *A build for macOS that does nothing.* Kiln and its servers run only on Linux. The Go libraries
  compile elsewhere for tests, because their protocol code does not depend on a socket.

**Known limits.**

- The library does not store which pieces of a disk are ready. After a restart, the caller reports
  the pieces that it knows to be complete, as in Go.
- The library opens files again through `/proc`, which must be mounted.
- A process with permission to write to the cache file can still open it for writing. VM processes
  must therefore run as another user, for example in a jail.
- A binary with `panic = "abort"` ends when a function of the caller panics.

**Tests.** Kiln's own clients load a memory and read a disk from the library, over real sockets and
without a guest. A simulated VM and property tests cover invalid messages and disconnects.
