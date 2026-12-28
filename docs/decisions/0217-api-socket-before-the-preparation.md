# 0217: API socket before the preparation

**Context.** `kiln serve` prepared an empty VM, a vCPU and several threads before it opened the API
socket ([0071](0071-a-server-makes-ready-what-every-vm-needs.md)). A server that waits for requests
gains from this work. A client that starts a server for one VM waits for it. On Graviton3, the time
from the start of the process to an answer of a restored guest was 4.20 ms with Kiln, and 4.03 ms
with Firecracker.

**Choice.**

- **The socket is open before the preparation starts.** The first request can arrive during the
  preparation, and waits in the socket.
- **A separate thread creates the VM.** `KVM_CREATE_VM` often waits for the kernel. In the meantime,
  the control thread reads the first request. A request that needs the VM waits for the thread.
- **The PCI slots are prepared only by an idle server.** If a request has already arrived, the
  creation of the machine prepares the slots that it needs.

**Measured** with `cargo xtask bench`. Medians of 30 runs with 95% intervals, on AWS bare-metal
hosts with Linux 6.12, for a guest with 512 MiB. "After" includes the placement of the loader
([0218](0218-loader-placement-after-a-restore.md)).

| Process start to a restored guest that answers | Before | After | Firecracker, with "after" |
|---|---:|---:|---:|
| `m7i.metal-24xl` (Intel) | 4.95 ms (4.87 to 5.23) | 4.49 ms (4.47 to 4.55) | 5.72 ms (5.66 to 5.82) |
| `c8a.metal-24xl` (AMD) | 4.55 ms (4.45 to 4.63) | 4.31 ms (4.26 to 4.33) | 5.28 ms (5.22 to 5.33) |
| `c7g.metal` (Graviton3) | 4.20 ms (4.19 to 4.22) | 3.88 ms (3.84 to 3.92) | 3.98 ms (3.96 to 4.02) |

On an Intel Pentium J5040 server, the first API response arrived 1.8 ms after the start of the
process, instead of 3.1 ms (medians of 200 starts). Requests to an idle server took equally long.

**Rejected.**

- *A definition of the command line with only the arguments of `serve`.* The parser then allocates
  less memory. A new guest started 0.1 ms earlier on Graviton3, and a restored one no earlier. The
  `boot` request of an idle server took 0.93 ms (0.85 to 0.93) instead of 0.68 ms (0.67 to 0.81).

**Costs.** An error of the preparation can occur after the socket is open. As before, the server
reports it to the client that requests a VM.
