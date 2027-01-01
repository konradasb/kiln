# 0098: Snapshot stream as the HTTP response

**Context.** The client of a snapshot request opens the output and sends the open file
([0050](0050-who-opens-the-files-of-a-snapshot.md)). TCP carries no open files, so a client of
`kiln expose` could not save a VM.

**Choice.** A `stream` without `fd` in the request makes the response the snapshot stream
([0097](0097-snapshot-streams.md)): status 200, the media type `application/vnd.kiln.snapshot-stream`,
and the stream until the connection closes.

- **The client chooses no path.** The VM process still opens no file.
- **The loader thread writes to the connection directly**, including the head of the response. The
  data does not pass through the control thread, which continues to answer other clients.
- **Any HTTP client can save a VM**, for example `curl`. `kiln expose` forwards the bytes unchanged.
- **The connection closes after the stream**, as for events. The `end` record of the stream shows
  that it is complete, so the response needs no length and no chunks.
- **A client that disconnects cancels the snapshot**, and the VM resumes, as for all snapshots.

**Rejected.**

- *A directory on the host, named when the VM is created.* It would have to be open for as long as
  the VM exists, and a compromised VM process could write to it at any time.
- *A separate request for the data after the snapshot was taken.* The VM would have to stay paused
  until a second request that may never arrive, or keep a copy of its memory.

**Known limits.**

- After status 200, a failure can only be reported by a stream without its `end` record. The reason
  is in the log of the VM process.
- A client that stays connected but does not read keeps the VM paused for up to 5 minutes
  ([0282](0282-time-limit-for-readers-of-streams.md)). A resume request does not end the snapshot,
  but closing the connection or stopping the VM does.
