# 0091: Metadata service

**Context.** A guest has to learn its name, its keys and its task, and cloud software requests these
from `http://169.254.169.254`. Firecracker has such a service: about 5,400 lines excluding tests,
with its own network stack that has timers, a tokenless first version as the default, and content
that is lost in a snapshot. Cloud Hypervisor has none.

**Choice.** A `metadata` field in the spec, holding any document and served by the VM process.

- **The network device intercepts frames for that address** and injects the replies into the frames
  that the guest receives. This therefore works with any tap device, in a jail, and in a forked
  child, which cannot open sockets. A host socket would work only in networks that Kiln creates.
- **A minimal TCP endpoint of our own.** Both ends are on the same machine, so frames arrive in
  order and are lost only if the guest drops them. There are no timers, no congestion control, and
  only one request per connection. It is about 1,100 lines including comments, all in a crate
  without `unsafe` that knows nothing about virtio, so tests and a fuzz target can play the guest.
- **Everything that a guest can fill is bounded:** 16 connections, 8 KiB per request, 1024 tokens
  and 16 other frames. On overflow, the new entry evicts the oldest, since only the guest itself
  loses anything.
- **Tokens are mandatory.** Tokenless requests are what attackers exploit in server-side request
  forgery, where they make a server fetch an address. There are no legacy programs to stay
  compatible with here.
- **Responses have a hop limit of one,** as token-based responses do on EC2 by default. A container
  in the guest with its own network does not receive them.
- **The document is part of the spec.** A snapshot therefore includes it, `overrides` replace it,
  and each child of a fork can have its own.
- **An update replaces the whole document.** With a merge, a secret omitted from the update would
  remain. To change a single value, take the document from the VM's spec.
- **The service can only be enabled from the start,** possibly with an empty document. Only then
  does the guest's network device inspect each frame, so all other VMs pay nothing. Measured against
  the previous build, on an Intel Pentium J5040 server with 20 runs each and without metadata, both
  builds gave the same results: 13.4 Gbit/s from the guest and 22 Gbit/s to it, 58 µs for a request
  and its response, and the same memory per VM.
- **The service uses the guest's initial sequence number as its own.** Initial sequence numbers are
  random so that off-path attackers cannot guess them, and there are no such attackers between a
  guest and its own network device.

**Rejected.**

- *A network stack from a library, such as smoltcp.* It is good, and does far more than is needed
  here: it has to be polled as time passes, and has buffers for every socket that it may ever need.
  The code that handles input from a hostile guest should be as small as possible.
- *`GET`, `PUT` and `PATCH /v1/vms/{vm}/metadata`,* as `docs/INTERFACE.md` had planned. The spec
  holds the document, and `PATCH /v1/vms/{vm}` already changes everything else.
- *Keys with a defined meaning,* such as a hostname that Kiln places where cloud-init looks for it.
  There are too many formats, and the image author knows which one applies.

**Known limits.**

- If the guest drops the last frame of a response for lack of memory, the response stalls until the
  guest sends a TCP keepalive probe. The client program will most likely give up first.
- The service has no IPv6 address yet.
