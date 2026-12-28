# 0229: Restarts of memory servers

**Context.** A VM with a memory server ended when the server did, if some of its memory was still
missing. An update of the server therefore ended every VM that was still loading. A disk server can
be restarted, because Kiln shares its cache file and knows which pieces are ready
([0158](0158-disk-server-protocol.md)). [0053](0053-the-memory-server-protocol.md) postponed the
same for memory: the new server would have to know what the old one had provided.

**Choice.** [Version 2 of the protocol](../memory-server-protocol.md#restarts). After the end of
the connection, Kiln connects to the same path again.

- **Kiln tells the new server the state.** Kiln knows which memory is missing. It sends `present`
  with the pieces that the guest has, `want` for each waiting access, and `soon` for the missing
  part of the working set. A server needs no state on disk, and may have crashed.
- **The server identifies the memory.** `welcome` contains the size and a name of the content,
  which Kiln compares with those of the first server. The guest already has a part of the memory,
  so a part of other content would corrupt it without an error. The name must come from the data of
  the server. The snapshot ID in `hello` does not prove anything, because a server can store other
  data under it.
- **`failed` remains final.** The end of the connection without this message means that another
  server can continue. A server that cannot find a chunk thus still ends the VM immediately, with
  its reason.
- **The time limit of an access continues** during the interruption. Only new content for the range
  restarts it. There is no second setting, and a server that crashes after each offer cannot delay
  the error forever. While nothing waits, Kiln connects again without a limit, since the guest is
  not affected.
- **Unread offers are dropped.** The new server does not know that Kiln still uses their files, and
  requests are cheap to repeat.
- **The normal path is unchanged.** The two fields in `welcome` and the comparison of the state of
  the connection are the only additions. No message or copy is added for a piece.

**Negotiation.** The server selects the version, as before. Kiln offers 1 and 2 at a path. Over a
connection from the client, Kiln offers only 1, because there is no path to connect to again. After
a restart, Kiln offers only 2, because a server of version 1 cannot identify its memory. In the
libraries, the identity is optional. Without one, they select version 1, so existing programs
behave as before.

**Confinement.** The thread that provides the memory could not create a socket or connect. If the
server at a path has selected version 2, this thread is now confined with
`Confinement::with_host_sockets`, as the thread of a disk server is. It can then create Unix
sockets and connect them, and keeps `CAP_DAC_OVERRIDE` if the VM runs as root without a jail. In
all other cases, its permissions are unchanged. It processes messages of the server, but none of
the guest.

**Rejected.**

- *A helper thread that connects,* and passes the socket to the confined thread. It would need the
  same permissions in the same process, for its whole lifetime.
- *A new connection from the client,* through the API. The program that controls the VMs would have
  to notice the restart, and reach every VM within the time limit.
- *A comparison of the content,* for example a checksum of the pieces that the guest has. The guest
  has changed its memory in the meantime, and the cost would be proportional to the size.
- *The device and inode number of a file,* as for a disk server. A memory server can send a new
  `memfd` for each piece.
- *A bitmap of the present pages* in place of ranges of pieces. It would exceed the size of a
  message for a large guest. A server that provides present memory again does no harm, because Kiln
  ignores it.

**Limits.**

- The identity protects against mistakes, not against a malicious server, which controls the
  content in any case.
- The new server must not change a file from which its predecessor has offered content. Kiln can
  still be reading this file when the predecessor has ended.
- A server cannot be downgraded to version 1 while VMs load their memory.
- On `x86_64`, a pause of the VM works during the interruption. KVM on aarch64 cannot interrupt a
  vCPU that waits for missing memory, so the pause waits for the new server, up to the time limit.
  [0235](0235-pauses-that-wait-for-memory.md) describes the other requests in this time. The end of
  a VM can wait for a device that accesses missing memory, up to the time limit, as with a server
  that does not respond.

**Tests.** Kiln's client loads a memory from several servers in turn: with unread offers, another
identity or size, repeated crashes and no return. The libraries for Go and Rust are tested with a
server that ends in the middle. Linux guests verify a file while their server is restarted, and are
paused and stopped without one. The fuzz target replaces the server after arbitrary messages.
