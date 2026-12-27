# 0167: Networks for forks from the SDKs

**Context.** A child of a fork needs its own network. `kiln fork` creates one for each child if the
network card of the parent has the backend `automatic` or `user`. The SDKs could only open existing
tap devices, so a program that forks VMs had to set up networks by itself, or run `kiln fork` and
parse its output. `kiln device add` had the same advantage over the SDKs.

**Choice.** The SDKs run the `kiln` program to create networks, and receive the open files.

- **A network is a set of open files.** Networks of both backends exist until their files are
  closed: the tap device keeps the network namespace, and the netlink socket keeps the packet filter
  rules ([decision 0038](0038-a-network-for-each-vm.md)). `passt` ends with its socket
  ([decision 0092](0092-userspace-networking.md)). The files can therefore be passed to another
  process, and nothing remains if that process is killed.
- **`kiln network create` sends the files over its standard output,** which must be a Unix stream
  socket (`SCM_RIGHTS`), with one line of JSON that describes them. Rust, Go and Python use it in
  `create_networks` and `CreateNetworks`.
- **`kiln relay --pass network=CARD` creates a network and adds its files to the request.** Node.js
  cannot receive file descriptors. The relay writes the description of the networks as the first
  line of its output, and the TypeScript SDK completes the request with it. A child requests a
  network with `{ create: true }`.
- **The result is an ordinary `ChildNetwork`.** `Fork` and `AddNetwork` accept it like the files of
  a tap device, and the API did not change.
- **Published ports remain with the parent.** The caller specifies other ports for a child, because
  two processes cannot listen on the same port.

**Rejected.**

- *An implementation in each SDK.* It consists of netlink messages, packet filter rules and the
  start of `passt`. Four copies would have to remain identical.
- *Creation by the VM process.* This process is confined, and has neither the privileges nor the
  system calls for it.
- *A daemon that creates networks.* Kiln has no daemon.

**Evidence.** For each of the four SDKs, a test on a lab host forks a Linux guest with an
`automatic` network into two children. The host reaches the parent and both children at three
different addresses.

**Known limits.**

- The program needs the same privileges as for a VM with this network: for `automatic`, those are
  `CAP_NET_ADMIN` and `CAP_SYS_ADMIN`.
- Networks can be created only on the host of the VM, as for all requests with open files.
