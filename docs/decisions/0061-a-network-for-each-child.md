# 0061: Per-child networking for forks

**Context.** Forked children resume with the parent's network addresses, and Linux cannot be told to
use different ones ([0060](0060-what-is-new-in-a-child.md)). Two guests with the same address cannot
share a network. A child process cannot create a network either: it may not open any files or leave
any namespace.

**Choice.**

- **Each child gets its own complete network**, of the same kind that `--net` creates
  ([0038](0038-a-network-for-each-vm.md)). These networks use identical addresses on the inside, so
  the guest has nothing to change. Each also has a unique address on the host, through which the host
  reaches the child.
- **The caller of the fork creates the networks in advance**, with `new_host_network`, and passes
  them in as open file descriptors: the tap device, and the socket that owns the host's rules. The
  parent does not have to pause for this and needs no additional privileges. When a child exits, the
  kernel removes its whole network, as for any VM.
- **Alternatively, the caller passes in its own tap devices**, for users who build their networks
  themselves. These must have the same MTU as the parent's. If they do not, the child gets an error
  instead of a VM, as on restore.
- **A child gets as many networks as its parent has.** Otherwise the fork fails, so no child can
  appear healthy while being unable to reach anything.
- **The gateway has the same MAC address in every network that Kiln creates.** Linux caches this
  address. When it was random, as it was previously, everything a guest sent after a fork was lost
  until Linux resolved the address again: the test was still waiting when it was stopped after a
  minute. A guest restored onto such a network must have had the same problem, but no test checked
  for it.

**Existing connections.** The parent's connections stay up, and only the parent has them. A child
still considers them open, but its packets now come from a different address, on which the peer
knows nothing about these connections. The peer therefore terminates them, and programs in the child
reconnect.

**Evidence.** A guest repeatedly connects to a peer outside its host, and also has a connection from
the host. It is forked into four children. All of them reach the external peer at once, within 0.12
seconds in one run; the test allows 4 seconds. The host reaches each of the five guests at its own
address, and the connection to the parent still carries data. The children keep running after the
parent exits, and once they have exited too, no interfaces or rules are left.

**Known limits.**

- The caller of the fork needs the same privileges as `--net`: `CAP_NET_ADMIN` and `CAP_SYS_ADMIN`.
- Creating a network takes about 4 ms. Callers that need children faster than that can create the
  networks ahead of time.
- Children cannot reach each other, just as other VMs cannot (0038).
