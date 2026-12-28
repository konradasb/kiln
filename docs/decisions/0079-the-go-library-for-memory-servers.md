# 0079: Go library for memory servers

**Context.** A memory server supplies the memory of a lazily restored VM ([decision
0053](0053-the-memory-server-protocol.md)). The author of a memory server should only have to
specify where the memory is. Without a library, most of the code deals with `userfaultfd`, regions
and the order in which faults are served.

**Choice.** The package `memoryserver` in [sdk/go](../../sdk/go/memoryserver) does everything except
fetch the memory. The caller provides a function that returns one chunk.

- **Fixed-size chunks.** Memory is divided into chunks of a single size, chosen by the caller. Every
  store that we know of keeps memory this way, and a chunk is the unit it can fetch. A chunk is
  fetched only once, however many vCPUs are waiting for it. With a function that fetched arbitrary
  ranges, each caller would have to track which fetches were already in flight.
- **Explicit chunk contents.** A chunk is a file, bytes or zeros, and is never any of these by
  accident. Bytes are first written to an in-memory file, because Kiln reads files. An unconstructed
  `Chunk` is an error, so that an overlooked error does not turn into zeros in a guest.
- **Faults take priority.** Data that a vCPU is waiting for comes first. Speculative fetches, for
  data that the guest is only likely to want, get half of the fetches and half of the window, so
  there is always room for a fault.
- **No retries.** Only the store knows which errors are transient. When `Fetch` fails, the VM stops
  and reports that error.
- **One goroutine owns a VM's state.** The goroutines that fetch and receive send it messages, so
  there are no locks.
- **Limits for each VM.** A VM process is untrusted, because its guest may have taken it over. The
  window is at most 64 offers, and a memory has at most 67,108,864 chunks. The lists of chunks
  store consecutive chunks as ranges, so a short message cannot allocate much memory. A panic in a
  function of the caller ends only the connection of one VM. A process can have at most 256
  connections, unless the caller changes the limit.
  [Decision 0220](0220-rust-library-for-memory-and-disk-servers.md) contains the reasons.
- **Standard library only,** like the rest of the SDK.

**Tests.** The tests exercise the protocol without a socket on every system, and with a socket on
Linux. On a lab host, a guest receives its memory in all three ways and finds its contents intact. A
guest whose store fails stops and reports the reason.
