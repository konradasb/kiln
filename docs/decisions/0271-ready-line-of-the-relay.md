# 0271: Ready line of the relay

**Context.** Node.js cannot send open files, so the TypeScript SDK sends such requests through
[`kiln relay`](../commands.md#kiln-relay). If a request was aborted, the SDK killed the relay, and did
not know whether the relay had already sent the request. It assumed so:

- **A fork** was cleaned up as if its children might exist. While the relay waited for a socket of a
  concurrent fork, the cleanup found the child of that fork at the same path, and deleted it.
- **A new disk** kept the empty overlay that the SDK had created, because the VM might use it.
- **A migration** was reported as one with an unknown outcome.

**Choice.** With `--report-ready`, the relay writes a line to its standard output before it reads the
request. The line follows once all files are open and the VM has accepted the connection. It is the
existing description of new networks, or `[]` if there are none.

- **The SDK writes the request only after the line.** An abort or a failure before the line means that
  the VM has received nothing. After the line, the request may have arrived.
- **The line also means that the relay listens on the sockets of the children.** The SDK remembers the
  files of the sockets at this moment ([decision
  0270](0270-ownership-of-processes-and-sockets-in-the-sdks.md)).
- **An older `kiln` refuses the option**, and the SDK reports that the program is too old.

**Rejected.**

- **Conclusions from the error of the relay.** A killed relay prints nothing. The SDK also needed a
  list of the errors that are possible after the request was sent.
- **A message after the request was sent.** The relay can be killed between the two.
- **SIGTERM and the exit code of the relay.** The relay may be waiting for a socket or a server, and the
  SDK would wait for it after each abort.
