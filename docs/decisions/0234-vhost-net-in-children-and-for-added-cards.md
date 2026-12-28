# 0234: vhost-net in children and for added cards

**Context.** The host kernel can serve the queues of a network card
([0132](0132-vhost-net-as-an-option.md)). Two kinds of cards could not use this, because the
confined process of a VM cannot open `/dev/vhost-net`:

- the cards of the child of a fork, which Kiln served itself;
- cards that are added to a running VM, for which Kiln refused `vhost = true`.

**Choice.** The client opens `/dev/vhost-net` once for each queue pair,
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
- **An added card requires the files**, because the client explicitly requests vhost-net for it. A
  failure is an error, as at the start of a VM.
- **A card that is added while the write log is on** is served by Kiln, like the other cards of the
  VM.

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
