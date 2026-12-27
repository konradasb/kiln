# 0176: Background process without a VM

**Context.** A migrated VM arrives in a process that already exists on the destination. Until now,
this was a process of `kiln serve`, which has no directory in the runtime directory of the user. The
VM was therefore missing from `kiln ps`, the commands could not use its name, and it had no console
log. `kiln run --detach` creates such a directory, but only together with a VM.

Cloud Hypervisor 55.0 has no list of VMs. Its destination is a VMM process whose API socket the user
chooses, and `ch-remote receive-migration` prepares it.

**Choice.** `kiln serve --detach --name web` starts a background process that waits for its VM.

- **The name is reserved at once**, by the same directory and lock as those of a background VM. A
  request for a VM without a name takes the reserved one. A request with a different name is
  refused.
- **The process records the VM.** For `kiln run --detach`, the command does so, because it receives
  the response. A migration is started on another host, so only the process knows of the arrival. It
  writes `vm.json` before it confines its thread, which cannot create files afterwards.
- **The defaults are those of a background VM**: the console log with its limit, and the vsock
  socket in the directory, if the socket on the source was also a default one.
- **An empty file `waiting`** marks the directory until the VM has arrived. `kiln ps` shows the
  state `waiting`, and `kiln expose` accepts the name.
- **`kiln rm` kills a waiting process.** The API has no request to end a process without a VM. The
  process ID comes from the socket (`SO_PEERCRED`), so it cannot belong to another program.

The JSON output of `kiln ps` contains only VMs, because a waiting process has no spec.

**Alternatives.**

- *A daemon that accepts migrations and starts processes.* The destination would need no preparation
  for each VM. The daemon would have full access to all VMs of the host, and Kiln has no daemon for
  this reason.
- *`kiln migrate` starts the process over SSH.* This replaces the certificates of `kiln expose` with
  a second mechanism for authentication, and excludes clients that use the API.
- *A record by `kiln expose`.* The gateway decrypts and forwards bytes. It would have to interpret
  requests, although it is the part that untrusted clients reach first.

**Consequence.** A client of the API can also create a background VM: it sends `POST /v1/vms` to the
socket of the waiting process.
