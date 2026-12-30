# 0264: Userspace networking on macOS

**Context.** VMs on a Mac have no network cards, because taps, vhost-net and passt exist only on
Linux ([0261](0261-hypervisor-independent-core.md)). A guest should reach the internet and publish
ports, as with `--net backend=user` on Linux ([0092](0092-userspace-networking.md)). The
requirements are the same as there:

- no root privileges, and no entitlement that Apple has to approve;
- the addresses of the guest stay 198.18.0.2/30 and 198.18.0.1;
- the guest cannot reach the loopback interface of the host;
- published ports listen on 127.0.0.1 by default.

**Candidates.**

| Program | Networks on macOS |
|---|---|
| QEMU | libslirp in the process, a socket to another program, or `vmnet.framework` |
| vfkit | NAT of Virtualization.framework, or a socket to gvproxy or vmnet-helper |
| Lima | a userspace network stack from the libraries of gvproxy, NAT of Virtualization.framework, or `vmnet` through a helper |
| libkrun | a socket to gvproxy or passt, or forwarded socket calls of a modified guest kernel |
| smolvm | forwarded socket calls through libkrun, or a virtio-net device with a proxy of its own |
| Tart | NAT of Virtualization.framework, or Softnet, a packet filter in front of `vmnet` |

- **`vmnet.framework`** needs neither root nor a restricted entitlement on macOS 26. It accepts a
  program with a local signature and the entitlement `com.apple.security.virtualization`. It fails
  the other requirements. It refused a network in 198.18.0.0/15, and a second network with the same
  addresses. A port forwarding rule has no address of the host, so a published port is open to other
  hosts. The guest also reaches the host directly over a bridge.
- **gvproxy** of [gvisor-tap-vsock](https://github.com/containers/gvisor-tap-vsock) is the network
  stack of Podman on macOS, with the licence Apache-2.0. It is one program without dependencies, and
  meets the requirements with the configuration below.
- **A network stack in Kiln** would need TCP with congestion control, retransmission and window
  scaling, exposed to hostile guests. It is not necessary.

**Choice.** `backend = "user"` starts one gvproxy process per card on macOS. The spec, the commands,
the API and the addresses do not change. The user installs gvproxy, as passt on Linux, and Kiln
searches for it in `PATH`.

1. **Frames over the standard streams.** gvproxy also listens on Unix sockets, with the protocol of
   passt. macOS gives such a socket a send buffer of 8 KiB, which only gvproxy could enlarge. Over
   its standard streams, gvproxy uses a socket pair of Kiln, with buffers of 4 MiB. In alternating
   runs, the median to the guest was 11.0 instead of 3.6 Gbit/s, and 7.2 instead of 4.9 Gbit/s from
   the guest (7 or 8 transfers of a prototype, Apple M4 under other load). There is also no socket
   in the file system, and gvproxy ends with Kiln from the first moment on.
2. **A length prefix for each system.** gvproxy precedes a frame on its standard streams with a
   little-endian `u16`, and passt with a big-endian `u32`. Kiln selects the format at compile time,
   so the code for Linux does not change. The field `socket` of a card therefore requires Linux. It
   exists for jails, which macOS lacks.
3. **No way to the loopback interface.** gvproxy translates an address of its network to 127.0.0.1
   by default. macOS also treats 0.0.0.0 as the loopback interface. The configuration translates
   both to 0.0.0.1, to which macOS has no route. As on Linux, the guest reaches services that listen
   on the address of the host in its network, unless `reach` forbids it.
4. **A token for the control interface.** The guest can send requests to gvproxy itself, which could
   publish ports. Kiln generates a random token for each process, and never uses it. gvproxy 0.9.0
   introduced tokens. Older versions reject the option, so Kiln refuses them.
5. **A sandbox profile.** gvproxy does not confine itself, unlike passt. `sandbox-exec` of macOS
   starts it with a profile that permits network connections and the name service, but no other
   files, programs or Unix sockets. The profile of the VM process is unchanged. gvproxy starts
   before the VM process installs it.
6. **Readiness.** gvproxy does not report the end of its start, and returns the exit code 0 even
   after an error. Kiln sends an ARP request for the gateway, and waits for the answer or for the
   end of the connection. After a failure, Kiln starts gvproxy again without a connection, to read
   its error message. During normal operation nobody reads its messages, because a guest can cause
   any number of them.

7. **A limit of 64 MAC addresses.** gvproxy stores the sender of each frame until it ends. Kiln
   drops the frames of a guest from further addresses, which could otherwise exhaust the memory of
   the host.

**Consequences.**

- A port that is published on 0.0.0.0 is also open on all IPv6 addresses. gvproxy is written in Go,
  whose `net.Listen` opens a socket for both protocols in this case. The sandbox profile could not
  prevent it: rules for IPv4 addresses, for IPv6 sockets and for ports either had no effect, or
  prevented the start. Listening on each current address instead would lose the ports whenever the
  Mac changes its network. The documentation of `ports` states this difference from Linux.
- A guest sends 11.0 Gbit/s to its host and receives 14.2 Gbit/s (Apple M4, macOS 26.5, guest with 2
  vCPUs and 512 MiB, gvproxy 0.9.1, `busybox nc`, 1 TCP connection, median of 10 transfers).
- A network adds 0.03 s to a VM that boots and powers off, which then takes 0.11 s (5 runs each).
- gvproxy ends when the VM ends for any reason, including `kill -9`.
- Automatic networks, tap devices, several queue pairs and vhost-net still require Linux. Two VMs on
  a Mac communicate only over ports that are published on another address than 127.0.0.1.
- Tests with hostile frames of a guest confirmed the isolation, with gvproxy 0.9.0 and 0.9.1. The
  test in `crates/kiln/tests/run_on_macos/networks.rs` repeats the part that a Linux guest can send.
