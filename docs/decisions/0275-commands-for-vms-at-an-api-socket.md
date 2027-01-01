# 0275: Commands for VMs at an API socket

**Context.** The commands found a VM by its name in the runtime directory, or by the URL of `kiln
expose`. A VM of `kiln jail` or `kiln serve --socket` has neither, although [the threat
model](../threat-model.md) requires a jail for untrusted guests. Its operator had to write requests
for `curl`, or to run `kiln expose` with certificates on the same host. Only the destination of
`kiln migrate` and the option `--socket` of `kiln metrics` and `kiln expose` accepted the path of an
API socket.

The client of such a socket often has more rights than the process behind it: root controls the VM of
an unprivileged user, in a directory of this user. The path alone then does not determine which
process the client reaches.

`ch-remote` of Cloud Hypervisor 55.0 takes the path of the socket for each request. Firecracker
1.19.0 has no client. Neither checks the process.

**Choice.**

- **Each argument for a VM accepts the path of its API socket.** An argument with a slash is a path,
  because the name of a VM cannot contain one. A socket in the current directory is `./vm.sock`. The
  commands ask the process for the name of its VM.
- **Commands that need the runtime directory refuse a path, and name the alternative.** These are
  `kiln logs`, `kiln fork`, `kiln device add` and `kiln disk merge --vm`. They read a log that Kiln
  does not write for such a VM, or open files and create networks that the process of the VM cannot
  reach in its jail.
- **`kiln cp` accepts `PATH:/path/in/guest`** if `PATH` is an existing socket. Another argument with a
  slash before the colon is still a file of the host.
- **A client follows a symbolic link in the path only if root or its own user controls the link.**
  The link and the directory that contains it must both belong to one of them.
- **The process must have the user that owns the socket**, unless this is root or the user of the
  client. The client compares the owner of the file with the credentials that the kernel reports for
  the connection (`SO_PEERCRED`, `LOCAL_PEERCRED`).

`kiln-unix-socket` implements the last two rules. The Rust SDK applies them to each connection, and
so do all commands, including `kiln metrics --socket`, `kiln relay` and both sides of `kiln migrate`.
`kiln expose` determines the owner before it confines itself, and checks each connection to the VM.
The SDKs for Go and Python implement the same rules.

The SDK for TypeScript applies only the rule for symbolic links. Node.js does not report the user of a
process at a socket, and cannot open a file relative to an open directory. Requests with open files
go through `kiln relay`, which applies both rules.

**Rejected.**

- *An option `--socket` for each command.* `kiln metrics` needs the name too, because the VM may not
  respond. The other commands would only get a second way to refer to a VM.
- *A search for the jails by name.* Kiln keeps no list of them
  ([0274](0274-metrics-of-jailed-and-unresponsive-vms.md)).
- *No symbolic links at all.* `/var/run` is one on most distributions, and so are `/tmp` and `/var` on
  a Mac.
- *A connection only to processes of the current user.* Root could not control a jailed VM.
- *All requests of the SDK for TypeScript through `kiln relay`.* Each request would start a process,
  and programs without open files would need the `kiln` program.

**Consequences.**

- A command first requests the name of the VM, and then sends its own request.
- The rules do not apply to `curl`.
- The SDK for TypeScript cannot detect a process of another user than the owner of the socket, or a
  path that its owner changes during the check. A program that controls the VMs of other users as root
  should use another SDK or the commands.
- The rules do not distinguish two processes of one user. Each jail needs a user of its own.
