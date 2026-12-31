# 0186: DHCP for automatic networks

**Context.** Decision [0038](0038-a-network-for-each-vm.md) gives the guest its address with the
kernel argument `ip=`. Seven distributions were booted with their own kernels on the lab host. Three
of them had no address:

| Guest | Applies `ip=` | Address before | With DHCP |
|---|---|---|---|
| Debian 13, Ubuntu 24.04 and 26.04 | in the initramfs | yes | yes |
| Fedora 44 | in the initramfs | yes | yes |
| Rocky Linux 9, Alpine 3.25, Amazon Linux 2023 | no | no | yes |

A DHCP server had been deferred, because it was assumed that Linux guests apply `ip=`.

**Choice.** Kiln answers DHCP requests on automatic networks, in the network card.

- **In the network card, not on the host.** A server in the network namespace of the VM would need
  an open socket, more system calls for the confined process, and a new socket in each child of a
  fork. The card already answers requests for [metadata](0091-metadata.md) in the same way.
- **No state.** The address is always the same, so the response follows from the request.
- **`ip=` remains for guests without an initramfs.** It gives an address to guests without a DHCP
  client, such as the minimal images of functions and tests.
- **One lease for each VM,** for the card that `ip=` also refers to. Two automatic networks have the
  same addresses, and two default routes would break the network that works today.
- **Little work for other frames.** The card reads the receiver address of each frame, and inspects
  only frames to all machines. Cards with a tap device of the user are not affected.

**Userspace networks** use the same server. passt and gvproxy have their own, but a network policy
drops the requests, which are broadcasts, before they arrive there. A guest with an initramfs then
had no address. With `socket`, Kiln answers only while the card has a policy, because the network
stack of the user can assign other addresses. The policy of a running VM can change.

**No `ip=` with an initramfs.** The kernel of a distribution contains no driver for the network
card, and loads it from the initramfs. `ip=` then delayed the boot:

- With `CONFIG_IP_PNP`, the kernel waits 12 s for the card before it starts the initramfs. Alpine
  Linux did.
- `ip=` refers to the card as `eth0`. In the initramfs of Debian and Ubuntu, `udev` renames the
  card, and the initramfs waited 180 s for the old name.

A guest with an initramfs and without a DHCP client now has no address. `boot.extra_arguments` can
contain `ip=` for it. Without an initramfs, Kiln also adds `net.ifnames=0`, so that the card keeps
the name in `ip=`.
