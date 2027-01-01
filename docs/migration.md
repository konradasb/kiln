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
  NFS or a network block device. The contents of a `temporary_overlay` are always copied. The file
  of an `overlay` is copied with [`--copy-overlay`](#copied-overlays). Such a disk needs only its
  image, its layers and the referenced files on the destination.
- **The initramfs of a VM from a [container image](oci-images.md),** at the path in `boot.initramfs`
  of its spec. Kiln has created this file, and removes it from the source with the VM. If the hosts
  do not share the image store, copy the file first. For another path on the destination, add
  `--set=boot.initramfs=PATH`.
- **A host kernel with the same features.** The destination refuses a guest that uses a feature of a
  virtio device that its kernel does not offer. For example, a guest with a network card cannot move
  from Linux 6.2 or later to Linux 6.1, which cannot [segment UDP
  packets](versions-and-support.md#host-kernels).
- **A suitable CPU.** The destination must have every CPU feature that the guest was given. To
  migrate between different processors, start the guest with a [CPU profile](cpu-profiles.md).
- **A suitable counter frequency.** An x86-64 destination whose time stamp counter has another
  frequency must support TSC scaling, as most server processors do. An aarch64 destination must have
  the same counter frequency.
- **The same or a later version of Kiln** on the destination.
- **The same operating system.** A VM cannot move between Linux and [macOS](macos.md#live-migration).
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
list that VM, and commands use its URL or the path of its API socket.

- **`--max-pause MILLISECONDS`** limits the pause for the last pages, and for the last sectors of
  [copied overlays](#copied-overlays). The default is 300 ms. Kiln estimates the pause from the
  measured speed of the transfer. If the guest writes too fast for the limit, the migration fails
  with `KILN-E0521`, and the guest continues on the source. Kiln syncs the disks that both sides
  share while the guest runs, and again during the pause. The estimate therefore includes the
  duration of the last sync. The estimate does not include the
  contents of a `temporary_overlay`, which are copied entirely during the pause.
- **`memory.prefault` can extend the pause beyond this limit.** The destination allocates the memory
  during the copy. If the guest has used little of a large memory and the connection is fast, the
  copy ends first, and the destination allocates the rest during the pause.
- **Host resources can differ.** By default, the VM uses the same paths and tap devices as before.
  `--net`, `--vsock` and the other flags of [`kiln snapshot restore`](snapshots.md#restore) replace
  them. Open files such as `/dev/fd/5` are not possible.
- **A paused VM** arrives paused.
- **A [deadline](deadlines.md#copies-of-a-vm)** keeps its remaining time.
- **On the same host**, the name of the process replaces the URL. After
  `kiln serve --detach --name web2`, the command is `kiln migrate web web2`. For a process started
  by `kiln serve --socket` or `kiln jail`, use the path of its API socket, which must contain a
  slash: `kiln migrate --vsock /run/web2.vsock web /run/web2.sock`.

## Copied overlays

By default, the destination opens the same [overlay](disks.md#overlays) as the source, on shared
storage. `--copy-overlay` copies it to a new file instead:

```sh
kiln migrate --copy-overlay disk0 web https://10.0.0.3:7443
```

The flag names a disk by its ID, and can be repeated. Both hosts need a later version than Kiln 1.0.

The overlay is copied like the memory: first completely while the guest runs, and then repeatedly
the sectors that the guest has written meanwhile. Only the last sectors are copied during the pause.

The destination needs:

- **The same image, at the same path.** Kiln checks only its size. With another image of the same
  size, the guest finds a damaged file system. The image must not change afterwards.
- **The same `layers`,** if the disk has any. Kiln compares their IDs. Data in layers that the spec
  does not contain, for example after a restore of a snapshot, becomes a part of the copy.
- **A [disk server](disks.md#disk-servers) with the same content,** if the disk uses one.
- **A directory for the overlay, and no file with its name.** Kiln creates the file at the path from
  the spec, and never replaces an existing file, even an empty one. To use another path, add
  `--disk disk0=overlay=/data/web.overlay`. An open file (`/dev/fd/N`) is not possible.
- **Enough free space** for the data in the overlay. Kiln does not check it in advance. If the
  storage becomes full, the migration fails.

What happens to the files:

| | File on the source | File on the destination |
|---|---|---|
| The migration succeeds | remains, and is outdated from now on. Delete it when you no longer need it | contains all data of the disk, also after a power failure |
| The migration fails or is cancelled | unchanged, and the guest continues with it | is removed |
| The destination process is killed during the copy | unchanged, and the guest continues with it | can remain. Delete it before the next attempt |
| `KILN-E0522` | unchanged, and the VM is paused | belongs to the VM, if it runs there |

- **Never start a VM with the outdated file.** The guest would continue with old data, and both
  copies would then differ.
- **The overlay in the image store is an exception.** For a VM from a [container
  image](oci-images.md#data-of-a-vm), Kiln has created the overlay. `kiln migrate` removes it with
  the VM on the source, like `kiln rm`, unless another VM needs it. This includes the VM on the
  destination, if both hosts share the store.
- **After `KILN-E0522`, check the destination** before you continue the VM on the source. On shared
  storage, the lock of the overlay prevents that both VMs run. Two copies have no common lock.
- **The next disk snapshot is a full one**, because the copy is a new overlay.
- **Rate limits do not apply.** The limits of the disk apply to requests of the guest, but not to
  the copy.

A destination in a [jail](jail.md) creates the file in its own directory, so the path must be valid
there.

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

**Kiln never runs the guest on both hosts.** The destination starts the guest only after the source
has unlocked the disk images and released the VM. The source removes its copy only after the
destination has reported that the guest runs. After `KILN-E0522`, a [copied
overlay](#copied-overlays) is an exception: check the destination before you resume the VM on the
source.

| Failure | Result |
|---|---|
| An image is missing on the destination, or its CPU lacks a feature or cannot provide the counter frequency | `KILN-E0520` before any memory is copied. If one side is Kiln 1.0, a wrong counter frequency is detected only after the copy. The guest continues on the source |
| The initramfs of a VM from a container image is missing on the destination | `KILN-E0520` before anything is copied. The guest continues on the source |
| The file of a [copied overlay](#copied-overlays) exists on the destination, or its image or a layer does not fit | `KILN-E0520` before anything is copied. The guest continues on the source |
| The storage of the destination is full, or fails | `KILN-E0520` during the copy. The guest continues on the source |
| A tap device or a vhost-user back end is missing on the destination, or the back end cannot load the state of the other one | `KILN-E0520` after the copy. The guest continues on the source |
| The connection ends during the copy, or the command is interrupted with Ctrl-C | The guest continues on the source |
| The command is interrupted with Ctrl-C during the handover | No effect. The command ends with the outcome of the migration |
| The VM is killed, or its deadline passes, during the handover | The VM ends when the outcome is known. If the guest runs on the destination, the stop reason is `migrated` |
| The connection or the process on the destination ends before the source has released the VM | `KILN-E0518`. The guest continues on the source |
| One of them ends after the release | `KILN-E0522`. The VM on the source stays paused, because the guest may run on the destination |
| The process on the source ends | `KILN-E0522`. The guest runs on the destination if the release has arrived there. Otherwise, it has ended, and the destination removes what it has received |
| The destination refuses the VM after its release, and another VM has locked a disk meanwhile | The error of the disk, such as `KILN-E0403`. The VM stays paused on the source. End the other VM, and then run `kiln resume` |
| `kiln migrate` is killed | For a destination on the same host, like Ctrl-C. Otherwise, the connection ends, because all data passes through the command |

| `kiln migrate` is killed | During the copy, the guest continues on the source. During the handover, the guest can run on the destination. The next command that changes the VM records the outcome. If the outcome is unknown, `kiln start` refuses the VM |

**If `kiln start` reports an interrupted migration,** check whether the guest runs on the destination
that the error names. If it does, remove the VM on the source with `kiln rm`. Otherwise, delete the
file `vm.json.migration` that the error names, and start the VM again.

After a failure before or during the copy, the process on the destination accepts another VM. After
a failure during the handover, the process exits.

Every wait for the other side ends after 10 s, so a connection that hangs has the same result as one
that ends. The README of [`kiln-migration`](../crates/kiln-migration/README.md#how-it-fails) lists
what both sides know after each step of the handover.

If `kiln migrate` is killed after the migration, the VM on the source is stopped with the reason
`migrated`. Remove it with `kiln rm`.

## Limits

- One connection carries all data.
- Kiln announces only the MAC addresses in the spec. If the guest uses others, for example for its
  own bridge or VMs, switches learn their new location from the next frame that the guest sends.
- The guest is never started before all of its memory has arrived (postcopy).
- Images, layers and disks without an overlay are not copied. A disk without an overlay must be on
  shared storage.
- Until the migration ends, Kiln refuses requests to resize a disk, to add or remove a device, to
  merge layers, to fork the VM or to create a snapshot.
- While the guest is paused for the migration, Kiln also refuses all other changes of the VM with
  `KILN-E0502`, because the destination would not receive them. For a VM that was paused before,
  this is the whole time of the copy.
- The size of the [hotplug memory](memory.md#memory-hotplug) does not change during a migration. A
  guest with a new requested size reaches it afterwards, on the destination.
- If the guest shuts down or reboots before its final pause, the migration fails with
  [KILN-E0504](errors.md#kiln-e0504). After a reboot, the VM continues on the source.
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

{ "connection": { "fd": 0 }, "max_pause_ms": 100, "copy_overlays": ["disk0"] }
```

`copy_overlays` contains the IDs of the disks whose [overlays are copied](#copied-overlays). The
field is new in version 1.4 of the API.

The second request returns when the guest runs on the destination. The VM on the source is then
stopped, with the reason `migrated`, and cannot be started again. A client removes it with
`DELETE /v1/vms/web`. It must do so at once if the source is a background VM. Only `kiln migrate`
records the migration in the files of the VM, and only after a kill of this command does `kiln start`
refuse a VM with an unknown outcome. After a restart of the source host, or if the process
of the VM was killed, `kiln start` would otherwise start a second copy of the guest.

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
- [0268](decisions/0268-sync-of-shared-disks-before-the-migration-pause.md): sync of shared disks
  before the migration pause
- [0244](decisions/0244-counter-frequency-in-the-first-migration-message.md): Counter frequency in
  the first migration message
- [0283](decisions/0283-certain-failures-of-the-migration-handover.md): Certain failures of the
  migration handover
- [0254](decisions/0254-migration-of-persistent-overlays.md): Migration of persistent overlays
- [0262](decisions/0262-unchanged-hotplug-memory-during-a-migration.md): Unchanged hotplug memory
  during a migration
- [0279](decisions/0279-records-of-interrupted-commands.md): Records of interrupted commands
