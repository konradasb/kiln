# 0299: Networks for thousands of VMs

**Context.** Each [automatic network](0038-a-network-for-each-vm.md) had a table of packet rules on
the host, which the kernel removes with the VM process. This table had two chains: a filter against
forged and foreign packets, and the address translation.

- Linux accepts at most 1,024 chains for each hook (`MAX_HOOK_COUNT`), so a host could have about
  1,000 networks.
- The host evaluates a filter chain for *every* packet that it receives, also for those of other
  programs. The cost of a packet therefore grew with the number of VMs. Linux evaluates a chain for
  address translation only for the first packet of a connection.
- Each active VM used three ARP entries, and Linux limits dynamic ones to 1,024 for all namespaces
  (`gc_thresh3`).

What must stay: nothing that affects other traffic is left behind after the last VM, even after
SIGKILL. A confined VM process cannot change the rules of others.

**Choice.**

- **The filter is in the namespace of the VM**, after the address translation. Kiln controls this
  namespace, and the guest does not. The host has no filter of Kiln any more. The rules are the same
  as before: a packet that leaves the namespace has its address as the source, and is not for
  another VM.
- **The host keeps one rule for each VM**, in a table with an owner: the address translation. It
  costs time only for new connections.
- **For more than about 1,000 VMs, the administrator creates one rule for all of them**, in the
  chain `outgoing` of the table `ip kiln`
  ([guide](../operations.md#more-than-1000-networks)). If this chain exists, Kiln creates no rule on
  the host. It is a setting of the host like `net.ipv4.ip_forward`, which these networks need too.
- **The ARP entries between the host and the namespaces are permanent.** Kiln knows both MAC
  addresses, because it specifies them when it creates the veth pair. Permanent entries do not count
  towards the limit. An active VM needs one dynamic entry, for the guest itself, whose driver can
  change its MAC address. `kiln doctor` does not check `gc_thresh3`: the default suffices for about
  1,000 active VMs, and the warning would appear on every host.

Running VMs of an older version keep their rules, and both versions work side by side. `reach` and
`kiln update --net` apply in the VM process, and are not affected. The tables of firewalld, Docker
and Kubernetes remain unchanged, and their filters still apply to the packets of guests.

**Rejected.** The statements about Linux refer to the sources of version 6.12.

- **No rule on the host, only a route.** Other hosts have no route to 198.18.0.0/15. The namespace
  could translate to an address of the host instead, but the host would then deliver the replies to
  itself.
- **A shared table that Kiln creates.** Without an owner, the table stays after the last VM. Every
  rule for address translation activates the connection tracking for all traffic of the host
  (`nf_ct_netns_get`), so the table would affect other programs. A reload of the firewall with
  `flush ruleset` also removes it for running VMs.
- **A shared table whose elements expire.** Only the elements of sets expire. The chain and its rule
  stay, with the effect above.
- **A shared table with an owner.** Linux removes it with the socket of the owner
  (`nft_rcv_nl_event`). The first VM would end the network of the others. A separate owner needs
  a daemon, or a channel between the processes of different VMs. The flag `persist` of Linux 6.9
  leaves the table behind.
- **Chains that belong to the network interface** (family `netdev`), or `tc`. They disappear with
  the interface, but cannot masquerade.
- **`ct zone`.** Zones separate connections with the same addresses. The addresses on the host are
  unique already.
- **A shared namespace between the host and the VMs.** One rule on the host would suffice, but the
  VMs would depend on each other ([0105](0105-udev-rule-for-kiln-interfaces.md)).

**Limits.**

- Without the shared rule, the time for a new connection of the host still grows with the number of
  VMs.
- If the administrator removes the shared rule, running VMs that were started with it lose access to
  other hosts until the rule is back.
- The addresses suffice for 65,535 networks.
