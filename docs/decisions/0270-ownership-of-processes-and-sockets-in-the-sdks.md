# 0270: Ownership of processes and sockets in the SDKs

**Context.** A program with an SDK must never control or delete a VM that it did not create. The path
of a socket does not show who created the VM behind it:

- **Launches.** An SDK started `kiln serve`, and waited until any process accepted a connection at
  the socket. Of two concurrent launches with the same path, one process gets the socket and the
  other ends. Both callers received the process of the first.
- **Forks without a response.** The SDK creates the sockets of the children, and deletes the children
  that may exist after a lost connection or a timeout. If a child does not exist, nobody listens on
  its socket any more. Another program can then replace the socket with that of its own VM. The SDK
  deleted that VM if it had the name of the child, and removed its socket.

**Choice.** The SDKs verify the identity of the process or the socket instead of the path.

- **Each launch has a random ID.** The SDK passes `--launch-id` to `kiln serve` or `kiln jail`, and
  the process reports the ID as `launch_id` in the response to `GET /v1/version`. A launch succeeds
  only after a response with its own ID. After any other response, the SDK waits until its own process
  ends, which takes at most half a second, and reports that the socket is in use.
- **A command line passes through every wrapper.** `sudo` closes the open files of its caller and
  removes environment variables, and the process ID is that of the wrapper.
- **The SDK remembers the file of each socket that it creates**, by device, inode number and time of
  modification, while it still listens on the socket. During a cleanup, it compares the file after it
  has connected and before it sends a request. It removes the socket only if the file is the same.
- **A failed launch ends its process with SIGTERM first.** A wrapper passes this signal on, in
  contrast to SIGKILL, and Kiln removes its socket. SIGKILL follows after one second.
- **An older `kiln` refuses the option**, and the error of the SDK says that the program must have the
  version of the SDK or a later one. This is the [documented
  requirement](../versions-and-support.md). The SDKs still work with running processes of older
  versions.

**Costs.** A launch needs one request instead of one connection. Between the comparison of a socket
and its removal, another program can still replace it. Linux has no system call that removes a name
only if it refers to a given file.

**Rejected.**

- **A comparison of process IDs.** It fails with wrappers.
- **An inherited pipe or socket.** `sudo` closes it, and an older `kiln` never answers on it.
- **An environment variable.** `sudo` removes it. An older `kiln` ignores it, and the SDK could not
  distinguish this from a process of another launch.
- **A lock beside the socket.** It excludes only programs that use the lock, and Node.js cannot lock
  files. In a jail, the caller may not be allowed to write to the directory.
- **A listening socket from the SDK.** Wrappers close it, and Node.js cannot pass one.
- **A second attempt without the option for older programs.** A command of the caller can have
  streams that work only once, and the defect would remain for these programs.

**Extension to forked children.** A forked VM does not inherit the launch ID, because its client did
not launch it. If a client is killed between a fork and its response, its children remain. The same
two questions then have separate answers:

- **Identity:** the request for a child could contain an ID, which the child reports as `launch_id`.
- **Ownership:** the request could contain the read end of a pipe of the client, as another open
  file. The child ends if the pipe closes before the client has confirmed that it knows the child. A
  fork passes open files over the socket of the parent, so no wrapper can close them. `kiln relay`
  would hold the write end for Node.js. An entry in `features` would announce the support.

[0279](0279-records-of-interrupted-commands.md) solves this for `kiln fork` without a change of the API.
For the SDKs, the questions remain open.
