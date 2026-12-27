# 0192: Networks passed to new and restored VMs

**Context.** A process in a jail has no capabilities, so it cannot create a network for a card with
`backend = "automatic"`. A jailed VM therefore had only a tap device or passt, and neither supports
egress rules (`reach`). The design of a cluster runs each VM in a jail and needs both. Since
[0167](0167-networks-for-forks-from-the-sdks.md), `kiln network create` creates a network outside
the process of the VM, and returns it as open files. Only a fork could use them.

**Choice.**

- **The field `networks` in the request for a VM**, with one entry per card ID. An entry has the
  same format as in a fork, so `kiln network create` and the SDK types stay unchanged.
- **The spec still has `backend = "automatic"`.** The network behaves like one that the process has
  created: addresses, DHCP, egress rules, rate limits, snapshots and forks are the same. The open
  files are not part of the spec, because a snapshot cannot contain them.
- **The numbers of the files are names**, as in `/dev/fd/N`, and not positions as in a fork. A
  request for a VM can contain both, and one order for all files is simpler than two.
- **A network without `rules` or `address` is refused.** It is a tap device, and egress rules on a
  tap device cannot work ([0089](0089-what-a-guest-may-reach.md)).
- **`network.passed` is a feature of its own.** A client that finds it can use networks in a jail,
  where `network.automatic` is absent.

**Rejected.**

- **A privileged helper that the jailed process asks for a network.** It is a second daemon and a
  way out of the jail.
- **Creation of the network by `kiln jail` before it drops its privileges.** The jail starts before
  the VM is known, and most VMs in a pool of prepared jails would hold an unused network.
- **Egress rules on tap devices.** Kiln does not know which side of a connection the host has
  opened.

**Consequences.**

- The process keeps the network of a stopped VM, so the VM can be started again without a request
  that contains files.
- The receiver of a [migration](../migration.md) cannot use such a network yet.
- The process of the VM enforces the egress rules, as for every other VM.
