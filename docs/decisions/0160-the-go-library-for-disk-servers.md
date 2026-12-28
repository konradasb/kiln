# 0160: Go library for disk servers

**Context.** A disk server fetches the missing pieces of a disk image
([decision 0158](0158-disk-server-protocol.md)). As with memory servers
([decision 0079](0079-the-go-library-for-memory-servers.md)), the author of a server should only
have to specify where the image is stored.

**Choice.** The package `diskserver` in [sdk/go](../../sdk/go/diskserver) does everything except
fetch the content. The caller provides a function that returns one piece.

- **An image outlives its VMs.** The caller creates one `Image` for each cache file. All VMs of the
  image share its record of the ready pieces, so each piece is fetched once per host. The memory of
  a guest, in contrast, belongs to one VM.
- **A lock protects an image.** Any number of connections use it, so no single goroutine can own its
  state as in `memoryserver`. The lock is never held during a fetch or while sending a message.
- **Pieces that a guest waits for have priority.** At most half of the fetches prefetch, in this
  order: the list from the caller, then a fixed number of pieces after each range that a guest waits
  for.
- **The VMs of an image take turns.** Each VM has its own list of the pieces that its guest waits
  for, and each fetch serves the next VM. With one common list, a VM that requests the whole disk
  would delay the reads of the others beyond their timeout. A piece in several lists is fetched
  once.
- **A failed fetch is an I/O error in the guest.** The next read of the piece fetches it again. The
  library does not retry by itself, because only the store knows which errors are transient.
- **The end of the server is not a failure.** The library closes the connections without a message,
  and the VMs connect to the next server.
- **The library does not record the ready pieces on disk.** After a restart, the caller reports the
  pieces that it knows to be complete. The library fetches the others again and writes the same
  content, which is harmless to running VMs.
- **Each VM receives its own read-only descriptor.** A VM process is untrusted, because its guest
  may have taken it over. The library opens the cache file again through `/proc/self/fd`, which
  also works for a file without a path. It removes the write permissions of the group and of
  others, since a process could otherwise open the file for writing in the same way. A shared
  descriptor would also share the status flags, such as `O_DIRECT`, with all VMs.
- **A process can have at most 64 connections,** unless the caller changes the limit. One VM process
  can thus not use up the open files of the server. The limit applies to each process, because a
  limit for all connections together would let one process lock out the others.
  [Decision 0220](0220-rust-library-for-memory-and-disk-servers.md) contains the details, which are
  the same for the Rust library.
- **Unread reports block further requests.** A VM therefore cannot fill the memory of the server.
- **A panic does not end the server.** The other VMs of the image continue.

The two libraries share the packages for the socket and for the order of the fetches, which are
internal to the module.

**Tests.** The tests exercise the protocol without a socket on every system. On a lab host, a guest
boots from a disk server, which is then replaced while the guest runs. The guest finds the content
of the disk intact, and each piece is fetched once.
