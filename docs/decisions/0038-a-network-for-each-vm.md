# 0038: Per-VM networking

**Context.** A guest with a network card needs a tap device, an address, a route out of the host,
and something to clean all of that up. With Firecracker and Cloud Hypervisor, this takes a page of
shell commands. In Kiln, the option `--net` should do it.

**Choice.** With `--net` without a value, or `backend = "automatic"`, Kiln creates the network.

- **One network namespace per VM.** The tap device is inside it, and a veth pair connects it to the
  host. The tap name and the guest address cannot clash with anything.
- **Every guest has the same address**, 198.18.0.2, with the gateway 198.18.0.1. A guest that is
  restored or forked elsewhere keeps its address. The namespace translates it to an address that is
  unique on the host. All these addresses come from 198.18.0.0/15, which is reserved for testing
  network devices, so no network should be using them.
- **The route to an address reserves it.** The host interface index leads to an address that is
  almost always free. It repeats after 65,535 interfaces, and a VM can run for longer than that.
  Linux accepts an address twice, but not a route, so Kiln adds the route first, and tries the next
  address if the route exists. VMs that start at the same time need no lock.
- **The kernel cleans up.** The namespace lives as long as the tap file descriptor, the veth pair as
  long as the namespace, and the host's rule table has an owner: the socket that created it. Nothing
  is therefore left behind after `kill -9`, and Kiln needs no privileges when the VM ends.
- **Kiln speaks netlink itself**, in the crate `kiln-host-network`. An owned table requires this,
  because a table owned by the `nft` program would be removed when `nft` exits. The host needs
  neither `ip` nor `nft`.
- **The kernel's `ip=` argument** gives a Linux guest its address. This requires no program in the
  guest. Setting `boot.arguments` replaces it, along with the other arguments.
- **The gateway is the name server.** The namespace forwards DNS queries to the host's first name
  server that is not on the loopback interface.
- **Guests are isolated.** Only the host can reach a guest: other VMs and other hosts cannot. The
  namespace drops packets whose source address is not the VM's own
  ([0299](0299-networks-for-thousands-of-vms.md)). It also limits the [number of
  connections](0300-limit-of-connections-per-guest.md).
- **Kiln changes nothing that it did not create.** If the host does not forward packets, Kiln and
  `kiln doctor` report which setting to change.

**Known limits.**

- Automatic networking requires `CAP_NET_ADMIN` and `CAP_SYS_ADMIN`. Users without these
  capabilities can specify a tap device that they own; use [userspace
  networking](0092-userspace-networking.md).
- A guest can reach the host itself, and everything that the host can reach. The guest is not
  isolated from the host's own network.
- A host firewall that drops forwarded packets also drops guest packets. Rules in Kiln's table
  cannot override another table.
- Only IPv4 is supported, and only one network card gets its address from the kernel arguments.
- Measured on an Intel Pentium J5040 server with 25 runs each, a guest's first program starts 17 ms
  later than with an existing tap device (239 ms versus 222 ms). Kiln accounts for 4 ms of that, and
  the guest's Linux kernel for the rest, spent acting on `ip=`. After the guest exits, the kernel
  takes a further 60 ms or so to tear down the network, and `kiln run` returns only then.
