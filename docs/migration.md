# Live migration

`kiln migrate` moves a running VM to another host. The guest keeps running while its memory is
copied, and is paused only for the last pages:

```console
$ kiln migrate web https://10.0.0.3:7443
web
```

## Requirements

- **The same disks on both hosts.** Every disk image with its referenced files, overlay, layer and
  pmem image must be at the same path on the destination, on storage that both hosts share, such as
  NFS or a network block device. A disk with a `temporary_overlay` needs only its image and the
  referenced files there. The contents of the overlay are copied.
- **A suitable CPU.** The destination must have every CPU feature that the guest was given. To
  migrate between different processors, start the guest with a [CPU profile](cpu-profiles.md).
- **A suitable counter frequency.** An x86-64 destination whose time stamp counter has another
  frequency must support TSC scaling, as most server processors do. An aarch64 destination must have
  the same counter frequency.
- **The same or a later version of Kiln** on the destination.
- **No [PCI devices of the host](pci-passthrough.md).** Kiln does not see their writes to the guest
  memory.
- **For [vhost-user devices](vhost-user.md), a back end on both hosts.** The back end on the source
  must support the [write log](vhost-user.md#write-log). For types other than `block`, `network` and
  `entropy`, both must also support the [transfer of their state](vhost-user.md#snapshots). The one
  on the destination must provide the same device with the same data, and listen on the same path
  unless `--vhost-user` names another one.

## Migrating a VM

The destination is a process without a VM, which `kiln serve --detach` starts. Between hosts, the
connection goes through `kiln expose`, which encrypts it and accepts only clients with a
certificate. [Remote access](remote-access.md#certificates) describes the certificates.

On the destination:

```sh
kiln serve --detach --name web
kiln expose web --listen 10.0.0.3:7443 \
  --certificate host.pem --key host.key --client-authority clients.pem
```

On the source, with the client certificate in `~/.config/kiln/credentials`:

```sh
kiln migrate web https://10.0.0.3:7443
```

The command prints the name of the VM at the destination, and removes the VM on the source. The VM
is then a background VM of the destination, like one started by `kiln run --detach`:

- `kiln ps` lists it, and the commands on that host use its name, such as `kiln console web`.
- Its name is the one given to `kiln serve`, whatever its name on the source.
- Its console log and its default vsock socket are in the runtime directory of the destination. The
  earlier console output is not copied.

From the source, commands use the URL, such as `kiln console https://10.0.0.3:7443`.

Until the VM arrives, `kiln ps` shows the state `waiting`, and `kiln rm web` ends the process. A
process started by `kiln serve --socket` or `kiln jail` can also receive a VM. `kiln ps` does not
list that VM, and commands use its URL.

- **`--max-pause MILLISECONDS`** limits the pause for the last pages. The default is 300 ms. Kiln
  estimates the pause from the measured speed of the transfer. If the guest writes too fast for the
  limit, the migration fails with `KILN-E0521`, and the guest continues on the source.
- **Host resources can differ.** By default, the VM uses the same paths and tap devices as before.
  `--net`, `--vsock` and the other flags of [`kiln snapshot restore`](snapshots.md#restore) replace
  them.
- **A paused VM** arrives paused.
- **A [deadline](deadlines.md#copies-of-a-vm)** keeps its remaining time.
- **On the same host**, the name of the process replaces the URL. After
  `kiln serve --detach --name web2`, the command is `kiln migrate web web2`. For a process started
  by `kiln serve --socket` or `kiln jail`, use the path of its API socket, which must contain a
  slash: `kiln migrate --vsock /run/web2.vsock web /run/web2.sock`.

## What the guest notices

| Part of the VM | After the migration |
|---|---|
| Memory, vCPUs, devices | unchanged |
| Clock | correct. The pause has passed for the guest as well |
| Network connections | continue if the destination is on the same network. Kiln announces the MAC address of each network card, so that switches forward its frames to the new host |
| vsock connections | closed |
| Random numbers | reseeded, if Linux has `CONFIG_VMGENID` |
| Host console, `exec` and event streams | closed |

## Performance

A 512 MiB guest with 64 MiB of random data moved in 1.03 s, and was paused for 38 ms (medians of 7
migrations between two hosts with an Intel Pentium J5040, over 1 Gbit/s Ethernet with mutual TLS).

Between two processes on one such host, a 512 MiB guest with 200 MiB of random data moves in 195 ms,
with a pause of 3.8 ms. Cloud Hypervisor 55.0 needs 329 ms, with a pause of 8.3 ms (medians of 30
runs, [decision 0179](decisions/0179-vm-creation-before-the-migration-pause.md)).

## Failures

**The guest never runs on both hosts.** The destination starts the guest only after the source has
unlocked the disk images and released the VM. The source removes its copy only after the destination
has reported that the guest runs.

| Failure | Result |
|---|---|
| An image is missing on the destination, or its CPU lacks a feature or cannot provide the counter frequency | `KILN-E0520` before any memory is copied. If one side is Kiln 1.0, a wrong counter frequency is detected only after the copy. The guest continues on the source |
| A tap device or a vhost-user back end is missing on the destination, or the back end cannot load the state of the other one | `KILN-E0520` after the copy. The guest continues on the source |
| The connection ends during the copy, or the command is interrupted with Ctrl-C | The guest continues on the source |
| The connection ends during the handover | `KILN-E0522`. The VM on the source stays paused, because the guest may run on the destination |

After a failure before or during the copy, the process on the destination accepts another VM. After
a failure during the handover, the process exits.

## Limits

- One connection carries all data.
- Kiln announces only the MAC addresses in the spec. If the guest uses others, for example for its
  own bridge or VMs, switches learn their new location from the next frame that the guest sends.
- The guest is never started before all of its memory has arrived (postcopy).
- Disks without a temporary overlay are not copied.
- Kiln does not announce the MAC address of a vhost-user network card. Switches learn its new
  location from the next frame that the guest sends.

## API

The client connects to the destination, sends `POST /v1/migrations`, and receives a connection in
both directions. It then passes this connection to the source as an open file:

```http
POST /v1/migrations HTTP/1.1
Connection: Upgrade
Upgrade: kiln-migration
Content-Type: application/json

{ "overrides": { "vsock": { "socket": "/run/web2.vsock" } } }
```

```http
POST /v1/vms/web/migrations HTTP/1.1
Content-Type: application/json

{ "connection": { "fd": 0 }, "max_pause_ms": 100 }
```

The second request returns when the guest runs on the destination. The VM on the source is then
stopped, with the reason `migrated`, and cannot be started again. A client removes it with
`DELETE /v1/vms/web`.

The SDKs do both, also over TLS:

| SDK | Function |
|---|---|
| Go | `client.Migrate(ctx, "web", destination)` |
| Python | `client.migrate("web", destination)` |
| TypeScript | `client.migrate("web", destination)` |
| Rust | `client.migrate("web", &destination, &options)` |

## Internals

| Crate | Content |
|---|---|
| [`kiln-migration`](../crates/kiln-migration/README.md) | the messages between the source and the destination |

Decision records:

- [0175](decisions/0175-live-migration-by-precopy.md): Live migration by precopy
- [0176](decisions/0176-background-process-without-a-vm.md): Background process without a VM
- [0177](decisions/0177-announcement-of-migrated-guests.md): Announcement of migrated guests
- [0178](decisions/0178-direct-transfer-of-migrated-memory.md): Direct transfer of migrated memory
- [0179](decisions/0179-vm-creation-before-the-migration-pause.md): VM creation before the migration
  pause
- [0244](decisions/0244-counter-frequency-in-the-first-migration-message.md): Counter frequency in
  the first migration message
