# 0074: The guest agent

**Context.** `kiln exec`, `kiln cp` and readiness checks need a program in the guest, which must be
optional. [0060](0060-what-is-new-in-a-child.md) leaves it to this agent to give a fork's
child new addresses and a new name. The Go and Python SDKs must also speak its protocol. The guest's
responses are untrusted, and every request to the guest is executed as its root user.

**Choice.**

- **`kiln-agent` is a single static program** that a guest starts as an ordinary service or as its
  init. The rest of Kiln works without it.
- **It listens on vsock port 1023.** Linux allows only privileged programs to listen below port
  1024, so no unprivileged guest user can impersonate the agent.
- **It serves only the host.** Guest programs can also connect to it over vsock loopback. The agent
  closes every connection whose CID is not 2. Otherwise, any guest user could gain root.
- **Each connection carries one operation.** No request IDs are needed to match responses, a slow
  reader blocks nobody else, and closing the connection ends the operation.
- **Each message has a type, a length and a payload:** one byte for the type, four bytes for the
  little-endian length, and a payload of at most 64 KiB. The first message is JSON and specifies the
  operation. Output, input and file contents are sent as raw bytes. This protocol takes only a few
  lines to implement in any language and needs no generated code.
- **A command is a program and its arguments,** not a shell command line. Callers that want a shell
  specify one. `kiln exec` exits with the command's exit code, with 128 plus the signal number as in
  a shell, or with 125 if Kiln failed.
- **The host decides where a file is written.** A copy from the guest never follows a symlink that
  arrived with the copied files, and rejects names containing `..` or `/`. Otherwise, a guest could
  write to any location that the user of `kiln cp` can write to.
- **`kiln exec` waits until the agent is listening,** as the SDK does for any port, and after a
  timeout reports that there is no agent. Scripts therefore need no retry loop after
  `kiln run --detach`.
- **Changing the name and addresses takes ordinary commands.** Each child of a fork can be given new
  ones with `kiln exec`, using the guest's own tools. The agent has no dedicated request for this.

**Rejected.**

- *A request to change addresses.* It would remove the guest's need for `ip` and `hostname`, which
  nearly all images include. The agent would need netlink, and its own policy on routes, IPv6 and
  whichever program manages the guest's network.
- *SSH.* It needs a network, keys and a daemon, and a fork duplicates the host key.
- *HTTP and JSON for everything.* A terminal needs bidirectional streaming, which HTTP/1.1 offers
  only after an upgrade. The result would be two protocols.
- *`tar` for file transfer.* Small images may not include it, and options differ between `tar`
  implementations. The host would have to parse an archive from a hostile guest, including
  everything the format allows.
