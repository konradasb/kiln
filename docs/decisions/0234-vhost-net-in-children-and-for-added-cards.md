# 0234: vhost-net in children and for added cards

**Context.** The host kernel can serve the queues of a network card
([0132](0132-vhost-net-as-an-option.md)). Two kinds of cards could not use this, because the
confined process of a VM cannot open `/dev/vhost-net`:

- the cards of the child of a fork, which Kiln served itself;
- cards that are added to a running VM, for which Kiln refused `vhost = true`.

A card with `vhost = true` also has no `kiln_network` metrics.

**Choice for children and added cards.** The client opens `/dev/vhost-net` once for each queue pair,
and passes the files with those of the tap device. The new field `vhost` of a network in the API
refers to them. The process that is to use a file connects it to its own address space, with
`VHOST_SET_OWNER`. For a fork, this is the process of the child.

- **An unconnected file has no owner.** In Linux 6.12, only `VHOST_SET_OWNER` takes a reference to
  the address space of the caller. A file that a client opens and passes on refers to no memory.
- **The driver holds this reference until the last copy of the file is closed.** The child therefore
  closes the connections of its parent, as before, and the parent closes its copies of the files of
  the child. A client must close its own copies after the request. The command line and the SDKs do
  this. A client that does not would keep the memory of the child allocated after its end.
- **A second owner is refused** with `EBUSY`, so a child cannot use a connection of another VM by
  mistake. Kiln also checks that a file is the device file of vhost-net, by its device number.
- **The control threads of forkable VMs and of VMs with hotplug may issue three more requests:**
  `VHOST_SET_OWNER`, `VHOST_GET_FEATURES` and `VHOST_SET_VRING_BUSYLOOP_TIMEOUT`. They could already
  start and stop the service. These threads still cannot open the device file.
- **A child does not depend on vhost-net.** If the client passes no files, Kiln serves the card, and
  the spec of the child has `vhost = false`. The command line and the SDKs pass none if the host
  does not offer the device. If the host refuses the connection in the child, for example because of
  a limit on threads, Kiln logs a warning and serves the card.
- **A process of Kiln 1.0 gets no files.** It refuses unknown fields, and can still run after an
  upgrade of the program. The command line and the SDKs therefore read the version of its API from
  `GET /v1/version`, if a card of the parent has `vhost`. The field exists since version 1.4. The
  names in `features` do not help, because they describe what a VM can use, not what a request can
  contain.
- **An added card requires the files**, because the client explicitly requests vhost-net for it. A
  failure is an error, as at the start of a VM.
- **A card that is added while the write log is on** is served by Kiln, like the other cards of the
  VM.

**Choice for the metrics.** The metrics still omit a card with vhost-net. The driver has no request
for statistics. The tap device counts the frames, but each way for a confined process to read its
counters has a disadvantage:

| Interface | Disadvantage |
|---|---|
| `/sys/class/net/NAME/statistics` | One open file for each counter. The jail has no `/sys` |
| `/proc/net/dev` | One file, but with the names and the traffic of all interfaces of the network namespace, which can belong to other VMs |
| `ioctl` on the tap device | No request for counters exists |
| Netlink (`RTM_GETSTATS`) | The socket can list all interfaces, addresses and routes of the namespace. A locked socket filter could restrict the replies to one interface |

The last one needs the fewest permissions, but still an additional socket for each card. A client
would have to create and pass it for each child and each added card, in the command line and four
SDKs. The host can read the same counters without any of this, so the documentation refers to the
tap device. Its directions are those of the host: `RX` is what the guest has sent.

**Rejected.**

- *`VHOST_SET_OWNER` in the client.* The kernel would then access the memory of the client.
- *A new owner for the connection of the parent (`VHOST_RESET_OWNER`).* Only the current owner may
  request it, and the parent still needs its connection.
- *An error if a child cannot have vhost-net.* A fork would then fail for a reason that the guest
  does not notice, and existing clients, which pass no files, could no longer fork such a VM.

**Evidence.** The rules for owners come from the source code of Linux 6.12 (`drivers/vhost/vhost.c`
and `net.c`). Tests with Linux guests, which need KVM, cover a child that the kernel serves and that
outlives the VM and the tap device of its parent, a child whose file already has an owner, and a
card that is added before and after the write log starts.

**Known limits.**

- A child with vhost-net needs two files for each queue pair of a card. A request carries at most
  253 files, so it has room for fewer children.
- A child that the kernel serves has no `kiln_network` metrics. Before this decision it had them,
  because Kiln served its card.
