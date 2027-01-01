# 0302: Lost writes to the cache files of disk servers

**Context.** The libraries for [disk servers](0158-disk-server-protocol.md) write each piece to a
cache file, and report it as ready without a sync. The kernel writes the file to the storage later.
If this fails, for example because a thin volume is full, Linux treats the data as written, and can
drop it from memory at any time. A guest then reads zeros or old data from a ready piece, without an
error. Nothing checked for this.

**Choice.** The libraries check the cache file for failed writes, and stop using a damaged one.

- **The check is `sync_file_range` on an empty range at the end of all files.** It returns the error
  of an earlier write-back, and neither starts a write nor waits for one. Linux reports an error
  only once for each open file, so the library remembers it.
- **The library checks the file** when an image is created, before a VM receives the file, after
  each piece is written, and before each report to a VM.
- **After a loss, all connections with the image end** with the message `failed`, and new ones are
  refused. The message asks the operator to stop the VMs and to remove the file.

**Rejected.**

- *A sync of each piece before its report.* The guest waits for this report, and the sync takes
  longer than many fetches.
- *A new fetch of the lost pieces.* The kernel does not report which data is lost, so the library
  would have to fetch all pieces again, to storage that has just failed.
- *A check by the VM after each read.* It costs a system call for each completion, for all VMs with
  a disk server.

**Limits.**

- A running VM keeps its record of the ready pieces, and continues to read them from the damaged
  file. The protocol has no message that withdraws a piece.
- If a cache file is complete and no VM connects, the library notices a loss only at the next
  connection.
- A new server does not learn of an error that the previous one has received. It must not use the
  file again.
- Servers without the libraries have to check their files themselves.
