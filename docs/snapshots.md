# Snapshots

A snapshot contains the memory, the vCPUs and the devices of a VM at one instant. Any number of VMs
can be restored from it, on this host or on another:

```console
$ kiln snapshot create web /snapshots/web
$ kiln snapshot restore --name web2 --set disks.disk0.temporary_overlay=/var/tmp /snapshots/web
```

On an AWS `m7i.metal-24xl` server (Intel Xeon Platinum 8488C), a 512 MiB guest runs again 1.5 ms
after the start of a restore, and answers a request over vsock after 3.7 ms (medians of 30 runs,
[benchmarks](BENCHMARKS.md)).

## Contents

| Part of the VM | In the snapshot |
|---|---|
| Memory, vCPUs, device state, spec | yes |
| Guest writes to a disk with a `temporary_overlay` | yes |
| Guest writes to the root disk of a VM from a [container image](oci-images.md#data-of-a-vm) | yes |
| Guest writes to another disk with an `overlay` | with `--with-disks` |
| Disk images and `layers` | no. They stay where they are, and must not change |
| Writes to a disk without an overlay | no |
| Network connections | yes, if the restored VM is on the same network with the same addresses |
| vsock connections | no. They are closed in the restored guest, and stay open in the source VM |

## Creation

- **The guest runs while it is saved, except for a short pause.** Its memory is copied while it
  runs. The VM is then paused for the pages that were written last. The pause of a 256 MiB guest
  took 6 ms, and 9 ms while it wrote to memory without a break (medians of 30 runs on an Intel
  Pentium J5040, [decision 0107](decisions/0107-live-memory-copy-for-snapshots.md)). A guest that
  writes faster than the host copies is paused for longer.
- **The snapshot contains the state at the moment of the pause**, which is after the request and
  before the response.
- **The disks are copied after the pause.** If the guest writes to data that is not copied yet, the
  write waits until it is.
- **To save a disk without an overlay**, pause the VM, take the snapshot, copy the disk, and resume
  the VM. The snapshot has ensured that all completed writes are in the file.
- **A snapshot contains the guest's secrets.** Anyone who can read the snapshot can read them.

### Progress

If a snapshot takes longer than a second and standard error is a terminal, `kiln snapshot create`
shows a line such as `40% of 7898MiB copied`. The line disappears when the snapshot is complete.
Other clients can read the event [`snapshot-progress`](#api).

### Cancellation

A snapshot is cancelled when its client disconnects. The VM then resumes if it was paused for the
snapshot, and the next snapshot can start.

| Client | Cancellation |
|---|---|
| `kiln snapshot create` | Ctrl-C, SIGTERM or SIGHUP |
| Go SDK | the end of the context |
| Python SDK | an exception in the calling thread, such as `KeyboardInterrupt` |
| TypeScript SDK | the `signal` of the options |
| Rust SDK | `Client::with_cancellation` |
| HTTP | the end of the connection |

- **No incomplete snapshot remains.** The command and the SDKs remove the directory. Only a client
  that is killed with SIGKILL, or that opened the files itself, leaves them. The restore of an
  incomplete snapshot fails.
- **The guest runs at once.** A guest with 8 GiB of memory, paused for a stream that nobody read,
  answered a request over vsock 1.5 ms after Ctrl-C (median of 10 cancellations, at most 4.1 ms,
  Intel Pentium J5040). During the copy to a directory the guest runs anyway. The longest gap
  between two answers in the second after Ctrl-C was 3.0 ms (median of 10).
- **A cancelled snapshot does not affect the next incremental one**, which still contains all
  changes since its parent.

## Restore

`kiln snapshot restore` prints the name of the new VM, which runs in the background. `--paused`
leaves it paused.

- **The restored VM has the name and paths of the saved VM**, unless a flag changes them. If the
  source VM still exists, the new one needs another name, other overlays, and its own tap devices
  and vsock socket.
- **The guest has the correct time.** The time since the snapshot has passed as if the VM had been
  paused, and due timers expire. With `--clock continue`, no time has passed for the guest, and its
  wall clock is behind until something in the guest sets it. On aarch64, at most 10 s pass for the
  guest, because Linux does not support a longer gap there
  ([decision 0116](decisions/0116-aarch64-restore.md)). The [guest agent](guest-agent.md) then
  corrects the wall clock. In a guest without the agent, `hwclock --hctosys` does the same.
- **The guest reports the time since the snapshot as stolen time** (`st` in `top`) on x86-64. This
  prevents an overflow in the scheduler of Linux
  ([decision 0210](decisions/0210-stolen-time-after-a-pause.md)). If the kernel of the guest does
  not support stolen time (`CONFIG_PARAVIRT_TIME_ACCOUNTING`), use `--clock continue` for snapshots
  that are older than a day.
- **The guest is told that it is a copy.** Linux reseeds its random number generator if it has
  `CONFIG_VMGENID`. Programs can detect the restore through `/dev/vmclock0`, where the disruption
  marker and the generation counter change. Until the guest has handled this, in its first moments,
  two VMs restored from one snapshot can still produce the same random numbers. Everything else that
  identifies the guest [is the same in every copy](#identity-of-a-copy).
- **The host CPU must have every feature that the guest was given.** To move guests between
  different processors, start them with a [CPU profile](cpu-profiles.md). `kiln cpu check SNAPSHOT`
  tells whether a host has these features, and `kiln snapshot inspect` lists them
  ([requirements of a snapshot](cpu-profiles.md#requirements-of-a-snapshot)).

### Identity of a copy

VMs restored from one snapshot, and the clones of a [fork](forks.md), are copies of one machine.
Kiln tells the guest about the copy, and Linux reseeds its random number generator. Nothing else in
the memory or on the disks changes. Renew what must be unique before the copies provide a service:

| Kept in each copy | Consequence |
|---|---|
| Host name, IP and MAC addresses | Copies conflict in a shared network. [Change them](guest-agent.md#host-name-and-addresses-of-a-fork), or give each copy its own network |
| DHCP lease and client ID | A DHCP server takes the copies for one machine, and gives all of them the same address. The client ID depends on the MAC address, or with systemd-networkd on `/etc/machine-id` |
| `/etc/machine-id` | Programs that identify the machine by this ID, such as the systemd journal, mix up the copies |
| SSH host keys, TLS keys and other keys on the disks | A client cannot distinguish the copies, and the keys of one copy are sufficient to impersonate the others |
| Keys, tokens and sessions in memory | The same. Restart or notify the programs that hold them |
| `/proc/sys/kernel/random/boot_id` | The same in all copies until the guest boots again, so it does not identify a boot |
| UUIDs of file systems and partitions | No effect inside each copy. If the disks of two copies are attached to one machine, a mount by UUID can select the wrong one, and XFS refuses the second |

- **The best template has no identity.** Create the snapshot before the guest generates keys and a
  machine ID, and let each copy generate its own.
- **A changed file is not sufficient.** Running programs keep the old key, ID or address until they
  are restarted or read the file again.
- **A single restore that replaces its source** needs none of this.

### Memory loading

| `--load` | Behaviour | Use |
|---|---|---|
| `lazy`, the default | Reads each page when the guest first accesses it. VMs restored from one snapshot share the pages that they only read | Fast start, many VMs of one snapshot |
| `eager` | Reads all memory before the guest runs. Each VM has its own copy, in huge pages where the host has them | A long-running guest with a large working set |

The memory of a lazily restored VM consists of small pages. This slows down programs with random
accesses to hundreds of MiB, such as large hash maps, by 10 to 27% compared with `eager`
([measurements](decisions/0119-small-pages-after-a-lazy-restore.md)). Sequential accesses are hardly
affected.

A VM with [reserved huge pages or prefaulting](memory.md#restores) is always restored with `eager`.

A lazily restored VM reads the snapshot for as long as it exists, so the content of the files must
not change. You can delete the files. If one of them is truncated, the VM ends.

On a Mac, [some options are missing](macos.md#snapshots), and a snapshot cannot move between Linux
and macOS.

A [memory server](memory-server-protocol.md) is a program that supplies the memory on demand, for
example from object storage. `--memory-server SOCKET` names its Unix socket. The directory of the
snapshot then needs only the file `state` and those of the disks, which can come from [a disk
server](#disks-from-a-server). If the server does not respond for
60 seconds, or `--memory-timeout`, the VM ends. Within this time, the server
[can be restarted](memory-server-protocol.md#restarts) if it identifies the memory. There are server
libraries for [Go](../sdk/go/memoryserver) and [Rust](../crates/kiln-content-server/README.md).

### Changed resources

A restore can replace every resource that the guest cannot see: names, paths, tap devices, sockets,
the console and limits. In the API, `overrides` takes the field names of the spec, keyed by device
ID:

```json
{
  "snapshot": {
    "path": "/snapshots/web",
    "memory": { "source": "server", "socket": "/run/memory.sock" },
    "overrides": {
      "networks": { "net0": { "tap": "tap7" } },
      "disks": { "disk0": { "path": "/dev/nbd3" } },
      "vsock": { "socket": "/run/web.vsock" },
      "serial": { "output": "fifo", "path": "/run/web.console" }
    }
  },
  "start": true
}
```

| Table | Fields |
|---|---|
| | `name` |
| `boot` | `kernel`, `firmware`, `initramfs`, used when the VM starts again |
| `memory` | `track_changes`, `huge_pages`, `prefault`, `shared` |
| `io` | `workers` |
| `balloon` | `size` |
| `disks.ID` | `path`, `referenced_files`, `overlay`, `temporary_overlay`, `layers`, `layer_server`, `direct_io`, `rate_limit`, `rate_limit_group`. The disk must have the same size and contents as before. A disk that had an overlay still has one, and only a new overlay can be of the other kind |
| `networks.ID` | `backend`, `tap`, `vhost`, `socket`, `ports`, `reach`, `receive_rate_limit`, `send_rate_limit`, `rate_limit_group`. The network must have the same MTU as before |
| `shares.TAG` | `path` |
| `vhost_user.ID` | `socket`. The [back end](vhost-user.md#snapshots) must provide the same device as before |
| `pmem.ID` | `path`, `rate_limit`. The [image](pmem.md#snapshots) must have the same size and contents as before |
| `vsock` | `cid`, `socket`, `host_ports`. The guest is told to read its CID again |
| `serial` | `output`, `path`, `keep`, `rate_limit`. Overriding `output` replaces all of them |
| `lifecycle` | `on_stop`, which is `stay` if not given here, `on_reboot`, `on_panic`, `panic_dump` or `panic_snapshot`, which replace each other, `forkable`, `shutdown_timeout_ms` and `deadline`, which [counts from the restore](deadlines.md#copies-of-a-vm) |
| `rate_limits` | Any. Each replaces the limit of the same name |
| `metadata` | The whole document, replacing the one in the snapshot |

A device that is not in the snapshot, or a field whose change the guest would notice, such as a
size, is an error. The flags of `kiln snapshot restore` correspond to these fields: `--name web2`,
`--disk disk0=copy.img`, `--net net0=tap7`, `--set lifecycle.on_reboot=restart`. A vsock socket that
Kiln had placed in its runtime directory follows the VM's name.

## Disks

A disk with a `temporary_overlay` is the simplest case: the image is shared and read-only, and the
snapshot contains the guest's writes. A restored VM reads those writes from the snapshot in place,
so many VMs can use one snapshot at once. It must remain unchanged for as long as they exist.

A restored VM writes to a new overlay. Without a flag, the overlay is created where the old one was,
and if a non-empty file is there, the restore fails with `KILN-E0413`. Only the root disk of a VM
from a container image always gets an overlay of its own, which `kiln rm` removes. To choose another
overlay, of either kind:

```console
$ kiln snapshot restore --disk disk0=overlay=web2.overlay /snapshots/web
$ kiln snapshot restore --disk disk0=temporary_overlay=/var/tmp /snapshots/web
```

A disk with [`direct_io`](disks.md#direct-io) also reads the files of the snapshot without the page
cache, so they must not be on a tmpfs. `--disk disk0=direct_io=false` disables the option for the
restored VM.

### Disks from a server

The files of the disks can stay in object storage. A [disk server](disks.md#disk-servers) then
fetches the parts that the guest reads:

```console
$ kiln snapshot restore --disk-server /run/disks.sock /snapshots/web
```

`--disk-timeout` and `--on-disk-timeout` correspond to `timeout_ms` and `on_timeout` of a disk
server. In the API, the field is `disk_server`:

```json
{
  "snapshot": {
    "path": "/snapshots/web",
    "disk_server": { "socket": "/run/disks.sock", "timeout_ms": 30000, "on_timeout": "stop" }
  }
}
```

- **The image `ID/disk-DISK` is the file `disk-DISK` of the snapshot `ID`,** unchanged. `kiln
  snapshot inspect` prints the `id`. The directories of the snapshot and its parents then need no
  files of disks. With a memory server too, each needs only `state`, and `initramfs` for a VM from a
  container image.
- **The disk image itself is separate.** It can be a local file, or come from the same or another
  server through `server` in the spec.
- **The files become `layers` in the spec of the VM,** such as `/run/disks.sock/5f0c…/disk-root`.
  The VM, its forks and its later snapshots need these images as long as they exist. A later
  snapshot contains only the writes since the restore.
- **To restore such a later snapshot from a server at another path,** use `--disk-server` again, or
  replace `layer_server` in `overrides`. The names of the images stay the same.
- **Each restore adds layers,** and a disk can have 16. Merge the files in the store with
  [`kiln disk merge`](commands.md#kiln-disk-merge) before that, and name the result in `layers`.
- **A merged snapshot has the `id` of its newest part.** Its disk file differs from that of the same
  name in the original snapshot. Replace the image only when no VM uses it.
- **A server that does not answer** before the VM exists causes
  [KILN-E0423](errors.md#kiln-e0423).

## Working sets

A restored guest faults in each page of memory on first access, which accounts for most of the time
until it responds. If the snapshot records which pages those are, Kiln has them ready when the guest
resumes. To record them, restore a VM, have it perform the task that later VMs will be restored for,
and then run:

```console
$ kiln snapshot record web /snapshots/web
```

This adds the file `working-set` to the directory, and every later restore uses it. The VM keeps
running meanwhile.

- Each snapshot can be recorded once. A VM that was itself restored with a working set would record
  the pages that Kiln preloaded. To record the working set again, remove the file first.
- The VM must have been restored lazily from files. If Kiln does not know which memory the guest
  used, the request fails with [`KILN-E0514`](errors.md#kiln-e0514). A VM in a [jail](jail.md) needs
  the `/proc` that `kiln jail` mounts.
- For VMs whose memory will come from a [memory server](memory-server-protocol.md), record the
  working set on the host that took the snapshot, before the memory is moved to the store. Keep
  `working-set` beside `state`. Every restore then sends it to the server with the message `soon`.

## Incremental snapshots

An incremental snapshot contains only what changed since the VM's previous snapshot or, if there has
been none since the restore, since the snapshot that the VM was restored from. This applies to
memory, and to disks that are in both snapshots. The VM needs `memory.track_changes = true`:

```console
$ kiln snapshot create web monday
$ kiln snapshot create --parent monday web tuesday
$ kiln snapshot restore --parent monday tuesday
```

- **Tracking slows the guest.** After each snapshot, the guest's first write to a page takes about
  3 µs longer on an Intel Pentium J5040, and about 2 µs longer on an Apple M4.
- **A restore needs the whole chain**, up to the full snapshot, with one `--parent` for each
  snapshot and in any order. `kiln snapshot inspect` shows the parent of a snapshot.
- **The parent must be the VM's last snapshot.** Otherwise the request fails with `KILN-E0509`, and
  the error names the parent that could be used. A failed or cancelled snapshot does not affect
  this.
- **A disk can be in at most 8 snapshots of a chain.** Merge a chain before it reaches that length.
- The first snapshot after a restore with `eager`, or from a memory server, also contains the pages
  that the guest only read.

`kiln snapshot merge` shortens a chain. It needs no VM and modifies none of the chain's snapshots:

```console
$ kiln snapshot merge --output full --parent monday --parent tuesday wednesday
$ kiln snapshot merge --output changes --since monday --parent tuesday wednesday
```

The first command creates a full snapshot from all three. The second creates a snapshot of the
changes since `monday`, which builds on `monday`. Both results have the `id` of `wednesday` and
replace it, also as a parent of other snapshots. Remove the old snapshots once no VM that was
restored from them is running.

## Streams

A snapshot can be written to a pipe, a socket or a file as one stream, which needs no directory on
this host. `-` stands for standard input or output:

```console
$ kiln snapshot create web - | ssh other kiln snapshot receive /snapshots/web
$ kiln snapshot create web - | zstd > web.zst
$ zstd -dc web.zst | kiln snapshot restore -
```

- **The VM is paused until the output has accepted the whole stream**, including the disks, so a
  slow reader extends the pause. If the reader accepts no data for 5 minutes, the snapshot fails and
  the VM resumes. The end of the command does not mean that the reader has stored the snapshot.
- **A stream that is cut off or damaged is refused**, with `KILN-E0506`.
- **A restore directly from a stream** reads all memory before the VM exists. It requires a full
  snapshot in which each disk has a `temporary_overlay`, or it fails with `KILN-E0515`.
  `kiln snapshot receive` stores any other stream as a directory first.

## Snapshots at a panic

With `lifecycle.panic_snapshot`, Kiln creates a snapshot when the kernel of the guest panics:

```toml
[lifecycle]
panic_snapshot = "/var/crash/web"
on_panic = "stop"
```

The VM is paused from the report of the panic until the snapshot is complete. A kernel that resets
the machine at once is therefore also saved. The VM then stops if `on_panic` is `stop`. Otherwise
the guest continues, and halts or reboots as its parameter `panic=` requires.

To examine the panicked guest, restore the snapshot in the paused state. A [debugger](debugging.md)
can attach to this VM, and `kiln dump` writes a [crash dump](crash-dumps.md):

```console
$ kiln snapshot restore --paused --name web-panic /var/crash/web
$ kiln dump web-panic web.core
```

- **Content.** The snapshot is complete, and never incremental. It contains the memory, the state of
  the devices and all [disks with an overlay](#disks). The restored VM needs new files for
  persistent overlays, as with any other snapshot.
- **Kiln creates the directory and its files with the VM**, because a confined process cannot open
  files. The files are empty until the first panic. The directory above must exist.
- **The snapshot of the first panic is kept.** Later panics are not saved, even after a reboot, a
  new start of the VM or `kiln start`. A restored VM may use the files, and the first panic often
  causes the next ones. To save another panic, move the directory away and create a new process for
  the VM with `kiln stop` and `kiln start`.
- **After an error, all files are empty**, for example because the disk is full. Kiln's log contains
  the reason, and a [metric](metrics.md#results-of-operations) counts the failure. `on_panic` takes
  effect, and the next panic is saved. A kill of the VM also cancels the snapshot.
- **A snapshot of a client** that is still copying the memory is cancelled by the panic. If it is
  already copying the disks, it is completed first. The next incremental snapshot has the same
  parent as without the panic.
- **Each VM needs its own directory.** Kiln locks it, and refuses a second VM with
  [KILN-E0431](errors.md#kiln-e0431). Children of a [fork](forks.md) have no directory, and are not
  saved. A VM that is restored from the snapshot of a panic has none either.
- **Restrictions.** The option cannot be combined with `panic_dump`, with PCI devices of the host,
  or with a [vhost-user device](vhost-user.md#snapshots) whose back end cannot save its state. A
  disk with a temporary overlay that is added to the running VM has no file in the directory, so the
  next panic cannot be saved.

The guest needs a [driver for the pvpanic device](crash-dumps.md#on-a-panic-of-the-guest). The
snapshot contains all secrets in the memory of the guest, and only the user of Kiln can read it.

## Compatibility

Every release reads all snapshots of its major version and of the previous one
([details](snapshot-format.md#version-compatibility)). Snapshots of Firecracker and Cloud Hypervisor
cannot be restored.

## API

A VM process cannot open files once a guest is running, so a guest that takes over the process
cannot open any either. Therefore **the client opens the snapshot files** and sends them with its
request over the Unix socket, using `SCM_RIGHTS`. A snapshot can thus be written wherever the client
can write, even from a jailed VM, and nowhere else. The [SDKs](api.md#client-libraries) take a
directory path and handle all of this.

`POST /v1/vms/{vm}/snapshots` identifies each file by its index among those sent:

```json
{
  "state": { "fd": 0 },
  "memory": { "fd": 1 },
  "disks": { "disk0": { "fd": 2 } },
  "incremental": { "parent": "f3c786a829f1ff0fbc0b9b007af72af4", "changed_pages": { "fd": 3 } }
}
```

- **The files must be regular and empty.** Create them accessible to their owner only. The names in
  the directory are `state`, `memory`, `disk-ID` and `changed-pages`
  ([snapshot-format.md](snapshot-format.md)).
- **Every disk with a `temporary_overlay` must have a file**, or the request fails with
  `KILN-E0513`. A disk with an `overlay` may have one.
- **If the client disconnects, no snapshot is produced**, and the VM resumes at once.
- **During the short pause, the VM's state is `paused`.** A pause request during this time leaves
  the VM paused afterwards. Until the response arrives, the VM cannot be forked or saved again
  (`KILN-E0502`). A stop request at any time also cancels the snapshot.
- **If the guest shuts down or reboots before the pause**, the request fails with `KILN-E0504`.
  After the pause, the snapshot does not fail. The VM is then paused until the snapshot is complete.
- **The event `snapshot-progress`** has the ID of the `snapshot`, the amount `written` and the total
  `size`. The size grows once, when the VM is paused, because it does not include the disks before
  that. The event is sent at most twenty times, and never for a snapshot that completes within 100
  ms.

For a stream, the client sends one open file, a pipe, a stream socket or a regular file:

```json
{ "stream": { "fd": 0, "parent": "f3c786a829f1ff0fbc0b9b007af72af4", "disks": ["disk0"] } }
```

`parent` makes the snapshot incremental, and `disks` lists the disks with an `overlay` that it
contains. **Without `fd`, the response is the stream**, as in `{ "stream": {} }`. This also works
[over a network](remote-access.md#http-clients-and-the-sdks). The status is 200, and the
connection closes after the stream.

To restore, `POST /v1/vms` takes a `snapshot` in place of a `spec`. `path` is a directory, or a file
or named pipe with a stream. `/dev/fd/N` in `path`, `parents` or `memory.socket` is [an open
file](INTERFACE.md#file-descriptors-in-place-of-paths) that the client sends with the request. The
files of the disks in `overrides` can be open files too:

```json
{ "snapshot": { "path": "/snapshots/3", "parents": ["/snapshots/1", "/snapshots/2"] }, "start": true }
```

### Restores from open files

A client can pass a snapshot to a process that cannot reach it, for example in a
[jail](jail.md). There are two ways:

| | Open directory | Open files |
|---|---|---|
| Request | `/dev/fd/N` in `path` or `parents` | `/dev/fd/N` for each file, in `files` |
| Permission of the user of the VM process | Read access to the directory and its files | None |

`files` maps the path of each file to the open file that replaces it:

```json
{ "snapshot": {
  "path": "/snapshots/3",
  "parents": ["/snapshots/1"],
  "files": {
    "/snapshots/3/state": "/dev/fd/5",
    "/snapshots/3/memory": "/dev/fd/6",
    "/snapshots/3/changed-pages": "/dev/fd/7",
    "/snapshots/1/state": "/dev/fd/8",
    "/snapshots/1/memory": "/dev/fd/9"
  }
}, "start": true }
```

- The keys are paths of `state`, `memory`, `changed-pages`, `working-set` and `disk-ID` in `path` or
  one of the `parents`. Any other key is refused.
- The files must be regular ones that are open for reading only.
- Kiln opens every file that is not listed by its path. If all files are listed, the directories
  need not exist for the VM process.
- Several VMs can use the same open files at the same time.
- A disk that is restored onto an `overlay` has the open file `/dev/fd/N` in its `layers`. `kiln
  start` needs this file again.
- `initramfs`, in the snapshot of a VM from a [container image](oci-images.md), cannot be replaced.
  If the user cannot read it, set `boot.initramfs` in `overrides`. The VM needs it only for its next
  boot.

On the command line, `kiln snapshot restore --file PATH=/dev/fd/N` names a file that `kiln` has
inherited. The SDKs have `CreateVm::with_snapshot_files` (Rust), `WithSnapshotFiles` (Go) and the
argument `files` of `restore` (Python and TypeScript).

### Working sets in the API

To record a working set, open the file and send it with the `id` of the snapshot to
`POST /v1/vms/{vm}/working-set`:

```json
{ "snapshot": "5f0c…", "file": { "fd": 0 } }
```

### Memory of a restored VM

A lazily restored VM runs before all of its memory is resident. Its `memory` field reports the
status, such as `{"state": "restoring", "missing": "312MiB"}`:

| `state` | All memory present | What the VM depends on |
|---|---|---|
| `resident` | yes | Nothing |
| `mapped` | yes | The snapshot files, for as long as the VM lives |
| `restoring` | no | The memory server, or the snapshot files |

When no memory is missing any more, a `restoring` VM becomes `resident` and emits the event
`memory-restored`. The memory server, or the snapshot's `memory` file, can then be removed. An
incremental snapshot can be taken before that point, because memory that was never loaded has not
changed. Operations that need all of the memory load the rest first, and fail with a dedicated error
code if the source is gone.

## Internals

[snapshot-format.md](snapshot-format.md) describes the files.

| Crate | Content |
|---|---|
| [`kiln-snapshot`](../crates/kiln-snapshot/README.md) | the files of a snapshot and their versions |
| [`kiln-paging`](../crates/kiln-paging/README.md) | lazy restores and working sets |
| [`kiln-memory-protocol`](../crates/kiln-memory-protocol/README.md) | the messages between a VM and a memory server |
| [`kiln-content-server`](../crates/kiln-content-server/README.md) | a library for memory servers |

Decision records:

- [0048](decisions/0048-the-snapshot-format.md): Snapshot format
- [0049](decisions/0049-what-a-restored-guest-finds.md): Guest state across snapshot and restore
- [0050](decisions/0050-who-opens-the-files-of-a-snapshot.md): Opening snapshot files
- [0051](decisions/0051-what-a-restore-may-change.md): Overrides on restore
- [0052](decisions/0052-restored-memory-comes-when-it-is-wanted.md): Lazy restore of guest memory
- [0053](decisions/0053-the-memory-server-protocol.md): Memory server protocol with the userfaultfd
  kept in Kiln
- [0054](decisions/0054-incremental-snapshots.md): Incremental snapshots
- [0056](decisions/0056-how-a-guest-learns-that-it-is-a-copy.md): Clone detection in the guest
- [0066](decisions/0066-disks-in-snapshots.md): Disks in snapshots
- [0070](decisions/0070-a-restore-reads-the-working-set-ahead.md): Working-set prefetch on restore
- [0086](decisions/0086-merged-snapshots.md): Merged snapshots
- [0097](decisions/0097-snapshot-streams.md): Snapshot streams
- [0107](decisions/0107-live-memory-copy-for-snapshots.md): Live memory copy for snapshots
- [0229](decisions/0229-memory-server-restarts.md): Restarts of memory servers
- [0236](decisions/0236-disk-layers-from-a-disk-server.md): Disk layers from a disk server
- [0239](decisions/0239-snapshots-at-a-guest-panic.md): Snapshots at a guest panic
- [0267](decisions/0267-snapshots-on-macos.md): Snapshots, migration and forks on macOS
