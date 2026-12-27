# 0144: Connection to a running passt

**Context.** Kiln starts one passt process per network card ([0092](0092-userspace-networking.md)).
A jailed VM process cannot do that, because its root directory contains no programs. A tap device in
a network namespace was therefore the only network for a jail, and it requires a privileged process
on the host.

**Choice.** `socket` is a new field of a network card with the backend `user`. Kiln connects to the
Unix socket at this path instead of starting passt.

- **The protocol is that of passt and of QEMU's `stream` backend:** Ethernet frames, each preceded
  by its length. Other network stacks with this protocol work too, if they use the addresses of a
  userspace network.
- **The operator configures passt**, including the addresses and the published ports. `ports`
  together with `socket` is an error, because Kiln could not apply it.
- **`reach` still applies.** The VM process enforces it on the frames, whichever program receives
  them.
- **`/dev/fd/N` is an open connection,** as for other paths
  ([0093](0093-file-descriptors-in-place-of-paths.md)). A client outside the jail can start passt
  with one end of a socket pair, and pass the other end to Kiln.
- **A child of a fork does not use the socket of its parent.** passt serves one client at a time,
  and closes the connection of a second one. `kiln fork` starts a passt process for each child, as
  before.
- **Kiln connects once for each start of the VM.** If passt exits, the guest has no network until
  the VM starts again, as with a passt process that Kiln has started.

**Rejected.**

- *passt in the root directory of the jail.* The VM process would need permission to start programs,
  and passt would need the network of the host inside the jail.
- *passt started by `kiln jail` before it enters the jail.* The spec, with its cards and ports,
  arrives only later, over the API.
- *A separate backend, such as `stream`.* The guest configuration, the DNS server and the MTU are
  those of `user`. Only the start of the program differs.

**Proof.** A jailed guest without a network namespace of its own answers on a published port of the
host. Other tests cover a background VM that restarts and forks, a passed connection, and a socket
without a program. All of them ran on an Intel Pentium J5040 server with passt from Debian 13.
