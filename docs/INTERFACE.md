# The interface: spec, command line and API

This document defines Kiln's interface for users and programs:

- [The spec](#the-spec): an example with all tables, the [rules](#rules), and the
  [kernel arguments](#kernel-arguments)
- [The command line](#the-command-line): [commands](#commands), [flags](#flags),
  [stopping](#stopping-a-vm), [output](#output-and-logs) and [exit codes](#exit-codes)
- [The API](#the-api): [states](#states), [file
  descriptors](#file-descriptors-in-place-of-paths), [networks of the
  client](#networks-of-the-client), and [versions](#versions) with all [features](#features)
- [Errors](#errors): the error document, and the categories of the codes
- [Files](#files): the runtime directory

The [index](README.md) lists the pages of each feature.

## The spec

**The spec is the only description of a VM.** Files and flags define it, the API accepts it,
`kiln inspect` prints it, and a snapshot contains it, always with the same field names ([decision
0010](decisions/0010-one-spec-for-files-flags-and-api.md)). This example contains all tables:

```toml
name = "web"                       # generated if left out

[boot]
kernel = "vmlinux"                 # ELF or bzImage; on arm64 an Image, also compressed
# firmware = "CLOUDHV.fd"          # in place of the kernel, on x86-64: firmware.md
initramfs = "initramfs.cpio"
arguments = "console=ttyS0 …"      # replaces Kiln's defaults
extra_arguments = "quiet"          # is added to them

[cpu]
count = 2                          # 1 by default
max = 8                            # limit for changes while the VM runs: hotplug.md. None by default
performance_counters = false       # hidden by default: they slow booting. Only x86-64
nested_virtualization = false      # lets the guest run VMs: nested-virtualization.md. Only x86-64
hyper_v = false                    # the Hyper-V interface of KVM, for Windows. Only x86-64
profile = { level = "x86-64-v3" }  # CPU features of the guest: cpu-profiles.md. The host's by default

[memory]
size = "1GiB"                      # 512MiB by default
max = "8GiB"                       # room to grow while the VM runs; none by default
track_changes = false              # allows incremental snapshots, but slows the guest down
huge_pages = "transparent"         # or "off", "reserved-2MiB" or "reserved-1GiB"
prefault = false                   # allocates all memory before the guest starts
shared = false                     # lets vhost-user devices be added later: memory.md

[balloon]                          # without it, the guest returns no memory to the host
size = "0B"                        # what the guest sets aside; can change while it runs
free_page_reporting = true         # the guest reports its free memory
deflate_on_oom = true              # the guest takes memory back before it kills a program

[io]
workers = 1                        # threads that serve device queues

[[disks]]
id = "disk0"                       # its kind and position by default
path = "rootfs.ext4"               # or a block device, such as /dev/nbd0
read_only = false
size = "20GiB"                     # larger than the image, only with an overlay
overlay = "web.overlay"            # gets all writes, and rootfs.ext4 stays as it is
# temporary_overlay = "/var/tmp"   # or an unnamed file there, which is deleted with the VM
layers = ["warm.overlay"]          # overlays between the two, frozen by earlier forks
# layer_server = { socket = "/run/disks.sock" }   # for "/run/disks.sock/warm" in layers: disks.md
direct_io = false                  # whether to bypass the page cache of the host: disks.md
queues = 1                         # for requests of several vCPUs at once: disks.md
format = "raw"                     # always explicit in what Kiln prints
rate_limit = { bandwidth = "100MiB", operations = 5000 }   # per second
rate_limit_group = "storage"       # a limit shared with other devices, in addition to its own

[[networks]]
backend = "tap"                    # automatic, tap, user
tap = "tap0"
mac = "06:00:00:00:00:01"
queues = 1                         # queue pairs, for several vCPUs at once: networks.md
vhost = false                      # served by the host kernel, without rate limits: networks.md
# reach = ["github.com", "tcp:10.0.0.5:5432"] # not for a tap device: networks.md
# ports = ["8080:80", "udp:5353:53"]         # for a user network: host port, guest port
receive_rate_limit = { bandwidth = "50MiB", bandwidth_burst = "10MiB" }
send_rate_limit = { bandwidth = "50MiB" }

[[shares]]
tag = "share0"                     # what the guest mounts: `mount -t virtiofs share0 /mnt`
path = "src"                       # a directory of the host: shared-directories.md
read_only = false
extended_attributes = false        # shared-directories.md#extended-attributes

# [[vhost_user]]                   # a device that another process implements: vhost-user.md
# id = "vhost0"
# type = "block"                   # network, file-system, scsi, entropy, console, ...
# socket = "disk.sock"             # where the process listens
# queues = 1
# queue_size = 256

# [[host_devices]]                 # a PCI device of the host: pci-passthrough.md
# id = "host0"
# address = "0000:01:00.0"         # as in `lspci -D`

# [[pmem]]                         # an image in the memory of the guest: pmem.md
# id = "pmem0"
# path = "models.ext4"
# read_only = true                 # shares the image and its pages with other VMs
# rate_limit = { operations = 100 }          # syncs each second

[vsock]
cid = 3
socket = "vsock.sock"             # a file in the VM's directory by default
host_ports = { 5000 = "agent.sock" }   # the only ports that the guest can connect to

[serial]
output = "terminal"                # terminal, file, fifo, none
# path = "console.fifo"            # for a file or a FIFO
# keep = "4MiB"                    # how much of the newest output a file keeps
rate_limit = { bandwidth = "1MiB" }

[rate_limits.storage]              # shared by all devices that name it
bandwidth = "1GiB"

[lifecycle]
on_stop = "exit"                   # or "stay", to keep the process after the VM has stopped
on_reboot = "stop"                 # or "restart", to boot again in the same VM
on_panic = "continue"              # or "stop", to stop the VM when the guest kernel panics
panic_dump = "/var/crash/web.core" # a crash dump of a panicked guest: crash-dumps.md
# panic_snapshot = "/var/crash/web" # or a snapshot: snapshots.md#snapshots-at-a-panic
forkable = false                   # allows forks, for which the process needs more system calls
hotplug = false                    # devices can be added and removed: hotplug.md
shutdown_timeout_ms = 10000        # for a shutdown by SIGTERM or `kiln stop`
# deadline = { after_ms = 30000, action = "pause" }   # or "stop", unless extended: deadlines.md

[metadata]
hostname = "web"                   # any document, for the guest to read: metadata.md
```

`kiln config schema` prints the [JSON Schema](vm.schema.json) of the spec, with a description of
every field. The key `x-kiln-host-resource` marks the fields that refer to resources of the host,
such as files, sockets, tap devices and memory. Its value lists the possible kinds and accesses:
`read`, `write` or `create`. There is no field for CPU affinity yet.

### Rules

These rules apply to every field, now and in the future:

- **Only `boot.kernel` or [`boot.firmware`](firmware.md) is required.** Everything else has a
  default, and `kiln inspect` shows the chosen values.
- **An unknown field is an error** that names the nearest known field. A typo never produces a
  subtly misconfigured VM.
- **A size has a unit:** `"512MiB"`. A bare number is rejected, because one reader would take it as
  bytes and another as MiB. Sizes use binary units, and `MB` is rejected with a hint. A duration is an
  integer, and the name of its field ends with the unit: `shutdown_timeout_ms = 10000`.
- **A relative path is relative to the file that contains it.** A path given in a flag is relative
  to the current directory. The API accepts only absolute paths.
- **An open file can be used wherever a path can:** `/dev/fd/5` as a `path`, `overlay`, `kernel`,
  `socket` or `tap` stands for file descriptor 5. On the command line, `kiln` must inherit the
  descriptor. In the API, the client [sends the open file](#file-descriptors-in-place-of-paths) with
  the request.
- **The image format is never guessed** from a disk's contents. A guest could write a qcow2 header
  to its raw disk and make Kiln open any file on the host at the next boot. The format is `raw`
  unless the spec says otherwise ([image formats](disks.md#image-formats)).
- **Rate limits are per second and strictly enforced** ([details](disks.md#rate-limits)).

These pages describe the effect of the fields:

| Table | Page |
|---|---|
| `[boot]` | [Kernel arguments](#kernel-arguments), [guest distributions](guest-distributions.md) |
| `[cpu]` | [vCPUs](hotplug.md#vcpus), [CPU profiles](cpu-profiles.md), [nested virtualization](nested-virtualization.md) |
| `[memory]`, `[balloon]` | [Memory](memory.md), [incremental snapshots](snapshots.md#incremental-snapshots) |
| `[io]` | [Queues of disks](disks.md#queues) and of [network cards](networks.md#queues) |
| `[[disks]]`, `[rate_limits.NAME]` | [Disks](disks.md) |
| `[[networks]]` | [Networks](networks.md) |
| `[[shares]]` | [Shared directories](shared-directories.md) |
| `[[vhost_user]]` | [vhost-user devices](vhost-user.md) |
| `[[host_devices]]` | [PCI passthrough](pci-passthrough.md) |
| `[[pmem]]` | [pmem devices](pmem.md) |
| `[vsock]` | [vsock](vsock.md) |
| `[serial]` | [Console](console.md) |
| `[lifecycle]` | [States](#states), [forks](forks.md), [hotplug](hotplug.md), [crash dumps](crash-dumps.md#on-a-panic-of-the-guest), [deadlines](deadlines.md) |
| `[metadata]` | [Metadata](metadata.md) |

### Kernel arguments

The default kernel arguments are `console=ttyS0 reboot=k panic=1`, on x86-64 also `pci=noearly`,
plus `root=/dev/vda` with `ro` or `rw` if there is a disk and no initramfs. A VM with a pmem device
and no disk has `root=/dev/pmem0` instead. The command line in a [unified kernel
image](guest-distributions.md#unified-kernel-images) follows the defaults. Kiln
adds further arguments for some devices:

| Device | Arguments | Reason |
|---|---|---|
| First network card with an [automatic or a userspace network](networks.md), without an initramfs | `ip=` and `net.ifnames=0` | The kernel configures the address of the card, which keeps its kernel name, such as `eth0` |
| Memory with a `max` | `memhp_default_state=online` and `memory_hotplug.online_policy=auto-movable` | Linux uses the added memory, and can give almost all of it back |

## The command line

```console
$ kiln run alpine echo hello
$ kiln run --kernel vmlinux --disk rootfs.ext4
$ kiln run -f vm.toml --memory 2GiB --disk path=data.img,read_only=true
```

### Commands

`kiln COMMAND --help` describes the flags of a command, with examples. The page
[Commands](commands.md) contains the help of all commands.

#### Lifecycle

| Command | What it does |
|---|---|
| `run` | Creates and starts a VM, attached to its console. The VM is removed when it stops, unless `--detach` is given |
| `create`, `start`, `stop`, `pause`, `resume`, `rm` | Each performs one step of a VM's lifecycle |
| `fork` | [Clones a running VM](forks.md) |
| `migrate` | [Moves a running VM](migration.md) to another host |

#### State and output

| Command | What it does |
|---|---|
| `ps`, `inspect`, `logs`, `console`, `events` | Inspect VMs |
| `metrics` | VM activity, as [Prometheus metrics](metrics.md) |
| `dump` | Writes a [crash dump](crash-dumps.md) of a guest, for the debuggers `crash` and `drgn` |
| `debug` | Connects [GDB](debugging.md) to the kernel of a guest |

#### Snapshots

| Command | What it does |
|---|---|
| `snapshot create`, `snapshot receive`, `snapshot restore`, `snapshot record`, `snapshot merge`, `snapshot inspect` | [Snapshots](snapshots.md) |

#### Container images

| Command | What it does |
|---|---|
| `run IMAGE`, `create IMAGE` | Start or create a VM whose main program is that of a [container image](#container-images-1) |
| `image pull`, `image import`, `image list`, `image remove` | Manage the container images of the current user, which Kiln converts to disks |
| `image spec` | Prints the spec of a VM from an image, for the API and the SDKs |

#### Changes to a running VM

| Command | What it does |
|---|---|
| `resize` | Changes the number of [vCPUs](hotplug.md#vcpus), the [memory](memory.md#memory-hotplug) or the size of a [disk](disks.md#resize) of a running VM |
| `update` | Changes [what a guest may reach](networks.md#updating-a-running-vm), its metadata, rate limits and other fields |
| `disk merge` | Merges the [overlay layers](forks.md#shared-and-separate-state) of a disk, of a running VM or in files |
| `device add`, `device rm` | [Add disks, network cards, shared directories, vhost-user devices, pmem devices and PCI devices of the host](hotplug.md) to a running VM, and remove them |
| `balloon` | Makes a guest [return memory](memory.md#balloon) to the host, and shows how much it uses |
| `reclaim` | Reclaims the free memory of a guest at once, for example before a snapshot |

#### Programs in the guest

| Command | What it does |
|---|---|
| `attach` | Attaches the terminal to the running program of a [container image](oci-images.md#background-programs) |
| `exec`, `cp` | Run a command in the guest, or copy files. Both need the [guest agent](guest-agent.md) |
| `forward` | Makes [TCP servers in the guest](guest-agent.md#tcp-ports-of-the-guest) available on the loopback address of the host, without a network card. It needs the guest agent |

#### API

| Command | What it does |
|---|---|
| `serve` | Serves the API for one VM, which a client then creates, or which [arrives from another host](migration.md). With `--detach --name web`, the result is a background VM |
| `jail` | Runs `serve` in a [jail](jail.md) |
| `expose` | Lets clients with a certificate reach the API of a VM over the network |
| `relay` | Connects standard input and output to the API of a VM, and passes open files. For clients that [cannot send them](#file-descriptors-in-place-of-paths) |
| `network create` | Creates networks for a program, which receives their open files. For [forks from the SDKs](forks.md#networks-from-the-sdks) |

#### Host, images and spec

| Command | What it does |
|---|---|
| `doctor` | Checks whether the host can run VMs, and suggests fixes |
| `explain` | Explains the cause and the fix of an [error code](errors.md) |
| `completion` | Prints a completion script for a shell |
| `disk convert`, `disk inspect` | Convert an [image](disks.md#image-formats) to a raw one, and print its format, size and referenced files |
| `kernel decompress` | Decompresses an [aarch64 kernel](guest-distributions.md#decompression-of-a-kernel) once, for a faster boot. A kernel that is not compressed is copied |
| `version` | The version, and with `--output json` the response of `GET /v1/version` |
| `config validate`, `config schema`, `config openapi` | Validate a spec file, and print the schemas of the spec and of the API |
| `cpu profile`, `cpu common`, `cpu check` | Create and check [CPU profiles](cpu-profiles.md), which let guests move between hosts with different processors. `cpu check` also checks whether a host can [continue the VM in a snapshot](cpu-profiles.md#requirements-of-a-snapshot) |

### Flags

- **Flags correspond to spec fields.** `--disk path=data.img,read_only=true` is an entry of `disks`;
  a value without `=` is its path. Common fields have short flags: `--kernel`, `--cpus`, `--memory`,
  `--net`. `--set cpu.performance_counters=true` sets any other field, so every field is available
  on the command line.
- **Flags override the file.** A repeated flag appends to a list.
- **A value that is valid JSON is parsed as JSON**, and any other value is a string: `cid=3` is a
  number, and `path=data.img` a string.
- **`--net` alone creates a network**, which is removed with the VM. The guest can reach whatever
  the host can, and only the host can reach the guest. This requires root privileges; `--net tap0`
  requires none. With `--net reach=internet` the guest can reach
  [no private network](networks.md), and with `--net reach=github.com` only this site.

### Names and lifetime

- **A VM is referred to by its name**, or any unique prefix of it. Most commands also take the path
  of an API socket, which must contain a slash ([jailed VMs](operations.md#commands-for-jailed-vms)).
  For a VM on another host, most
  commands take the URL of its `kiln expose` instead, such as `https://10.0.0.2:7443`
  ([remote access](remote-access.md#commands)). Behind a gateway, the URL also has a path, and an
  [access token](remote-access.md#access-tokens) can replace the client certificate.
- **A VM exists until `rm`**, even after it has stopped, so that `inspect` and `logs` can show why.
  `start` starts it again, also after a [restart of the host](operations.md#restart-of-the-host).
  `rm` refuses to remove a running VM unless `--force` is given. `rm --stopped` removes all stopped
  VMs, including those whose process was killed.
- **A VM started by `run` without `--detach` also appears in `ps`**, and other commands can reach
  it. It is removed when it ends.

### Stopping a VM

- **`stop` is graceful first.** It presses the power button, and kills the VM after `--timeout`. The
  default is `lifecycle.shutdown_timeout_ms` in the spec of the VM, or 10 s. `--force` skips the
  graceful shutdown.
- **`stop` refuses a paused VM** with `KILN-E0301`, because its guest cannot shut down. Resume the VM
  first, or use `--force`.
- **`SIGTERM` is graceful too**, as are `SIGINT` and `SIGHUP`. A process with a running VM presses
  the power button, and exits once the guest has shut down. It kills the VM on a second signal, on
  `SIGQUIT`, or after `lifecycle.shutdown_timeout_ms`. A paused VM is killed at once, because its
  guest cannot react. A process without a VM exits at once, also while it waits for the data of a
  snapshot stream or a migration.
- **Both press the button again each second** until the guest has shut down. A guest that is still
  booting misses the first press. An API request presses the button once.
- **Ignored signals** remain ignored, so a VM started by `nohup kiln run` keeps running after its
  terminal is closed.

### Output and logs

- **Output** is a table for people. `--output json` prints the API's own documents. Progress and
  errors go to standard error, so that a pipe carries only results.
- **`run` hands the terminal to the guest**, with every key, including Ctrl-C. Ctrl-] ends the VM.
  If the input is a pipe or a file, no byte has this effect.
- **`--log`** or `KILN_LOG` sets the level of Kiln's logging to standard error: `warn` by default.
  A guest can cause warnings and errors, so each place in the code can log 10 of them at once and
  then one a minute, with a count of those omitted.
- **`--log-format json`** or `KILN_LOG_FORMAT=json` writes the log and the error of a command as
  [JSON](tracing.md#logs), one object per line.
- **`OTEL_EXPORTER_OTLP_ENDPOINT`** and other standard variables turn on [OpenTelemetry
  traces](tracing.md). `TRACEPARENT` makes a command part of a trace.

### Exit codes

| Exit code | Meaning |
|---:|---|
| 0 | Success. For `run`: the guest ended, or the user ended the VM |
| 1 | Failure |
| 2 | The command line, the spec or the request is invalid |
| 3 | The host does not support the operation; see `kiln doctor` |
| 4 | No such VM, device or container image, or the prefix of a name is ambiguous |
| 5 | The VM's state does not allow the operation, or a VM uses the container image |
| 10 | The guest crashed, or did not release or complete something in time: the errors `KILN-E0901` to `KILN-E0903`, `KILN-E0907` and `KILN-E0908` |
| 125 | For `exec`, `attach` and `run IMAGE`: Kiln failed. Any other code is that of the command in the guest, or 0 after `attach` was detached |
| 126, 127 | For `run IMAGE`: the program cannot be executed, or does not exist |
| 134 | Kiln itself crashed, and standard error shows where |
| 128 + n | Signal n terminated Kiln, following shell convention |

`start`, `stop`, `pause`, `resume` and `rm` accept multiple VMs. If one fails, they continue with
the others, report the error for each, and exit with the code of the first failure.

### Container images

`kiln run IMAGE [COMMAND...]` starts the program of an image as the main program of a VM. The guide to
[container images](oci-images.md) describes the behaviour. These rules are stable:

- **The names and options are those of Docker.** `alpine` means `docker.io/library/alpine:latest`, and
  `--env`, `--user`, `--entrypoint` and others have the meaning of those of `docker run`. An IMAGE that
  begins with `/` or `.` is a path. All options precede the image.
- **An image is one disk**, a read-only file with an ext4 file system. `image list --output json`
  contains its path. The same image gives the same disk, byte for byte. A later version of Kiln can
  create disks in another format, under another path, and leaves the existing ones as they are.
- **`kiln attach` never ends the program by itself.** Neither a signal nor the end of the input of
  the command reaches the program. Ctrl-] detaches if the program has a terminal, and Ctrl-C
  otherwise.
- **The exit code is that of the program.** For a background VM, `kiln ps` and the field
  `stop.exit_code` of `kiln inspect` contain it.
- **Kiln never removes an image by itself**, and `image remove` refuses if a VM of the current user has
  the disk in its spec, or if any running VM has opened it.
- **`kiln rm` removes the data of the VM.** They are in the directory `vms` of the image store, with a
  directory for each VM:

  | File | What it is |
  |---|---|
  | `initramfs.cpio` | The guest agent and the configuration of the program, with its environment |
  | `root.overlay` | All changes to the root disk |
  | `vm.json` | The [record of the VM](#files), which VMs without an image also have |

| Environment variable | Meaning |
|---|---|
| `KILN_IMAGES` | The directory of the images. The default is `$XDG_DATA_HOME/kiln/images` or `~/.local/share/kiln/images`, and `/var/lib/kiln/images` for root |
| `KILN_KERNEL`, `KILN_AGENT` | The kernel and the guest agent, instead of those of the release |
| `DOCKER_CONFIG` | The directory of the credentials for registries. The default is `~/.docker` |
| `REGISTRY_AUTH_FILE` | The file with the credentials of Podman. The default is `$XDG_RUNTIME_DIR/containers/auth.json`, and then `~/.config/containers/auth.json` |
| `HTTPS_PROXY`, `ALL_PROXY`, `NO_PROXY` | The HTTP proxy for registries, and the servers that need none. Names in lower case have priority |
| `SSL_CERT_FILE` | The certificate authorities for registries. The default is the list of the host |

## The API

The API is HTTP/1.1 and JSON, under `/v1`, on a Unix socket. `kiln expose` offers the same API on
TCP with mutual TLS ([remote access](remote-access.md)). The [API guide](api.md) lists every
request, and [`openapi.json`](openapi.json) describes them for programs. The design follows these
rules:

- **Each process has one VM**, so `kiln serve` answers a second `POST /v1/vms` with a conflict. The
  paths still name the VM, so that a service managing many VMs could offer the same API.
- **Requests are idempotent.** Pausing a paused VM succeeds. Creating an existing VM succeeds if
  the spec is the same, and is a conflict if it differs. A repeated removal of a device fails with
  status 404 once the device is gone.
- **A request returns when the operation has completed**, with the new state. A long-running
  operation reports progress as events, and is cancelled if the client disconnects, leaving the VM
  as it was. Ctrl-C therefore [cancels a snapshot](snapshots.md#cancellation), and the command
  removes the incomplete files.
- **Events** have increasing numbers. A client receives all events since the VM was created, and
  then each new one as it happens. A client that reconnects with `Last-Event-ID` receives the
  events it missed, or an event of type `missed` indicating that some are no longer available. New
  types may be added, so clients must ignore unknown ones.

### States

```text
            start            pause
 created ─────────▶ running ◀──────▶ paused
    │                │   ▲   resume     │
    │                ▼   │ start        │
    └─────────────▶ stopped ◀───────────┘
```

The spec determines what the process of a stopped VM does. With `lifecycle.on_stop = "stay"` it
serves clients until the VM is deleted. With `"exit"` it exits once all clients have received their
responses and events, and its exit code shows whether an error occurred. `kiln run` uses `exit` by
default, and `kiln serve` uses `stay`. The process of a background VM always stays.

A stopped VM records why it stopped: `powered-off`, `rebooted`, `crashed`, `killed`, `failed`,
`migrated` or `deadline`. It can be started again, with the same spec, by `POST …/start`, except
after a [migration](migration.md) or a [deadline](deadlines.md#after-the-deadline) that no client
has extended. Until it is deleted it keeps its disks and network cards, but none of the guest's
memory. If the machine was lost because a device failed to quiesce, `start` fails with `KILN-E0301`.

The reason is `crashed` if the guest kernel panicked, or if a fault shut a vCPU down. Kiln learns of
a panic through the ACPI device `QEMU0001` (pvpanic). A guest whose kernel has no driver for this
device counts as `rebooted` or `powered-off` instead.

For a VM from a [container image](#container-images-1), `exit_code` is the exit code of its program.
The guest reports it, so it is as untrusted as the output of the program.

**A panic of the guest kernel** is reported at once, with the event `panicked` and the field
`panicked` of the VM. `kiln ps` shows such a VM as `running (panicked)`. With `lifecycle.on_panic =
"continue"`, which is the default, the guest continues: its kernel can save a crash dump, and then
reboots or halts, as its parameter `panic=` requires. With `lifecycle.panic_dump`, Kiln itself first
writes a [crash dump](crash-dumps.md#on-a-panic-of-the-guest), and with `lifecycle.panic_snapshot` a
[snapshot](snapshots.md#snapshots-at-a-panic). With `"stop"` the VM then stops with the reason
`crashed`, regardless of `on_reboot`.

A guest reboot stops the VM, because `lifecycle.on_reboot = "stop"` is the default. With `"restart"`
the VM keeps running and the guest boots afresh: clients that follow the events receive `rebooted`,
and console clients stay attached. With the default arguments a panicking kernel also reboots, so a
kernel that cannot boot reboots in a loop.

### File descriptors in place of paths

A client can open the files of a VM itself, so that Kiln needs no permission to open them. The spec
names each file by a number:

```json
{ "spec": { "disks": [{ "path": "/dev/fd/5" }], "networks": [{ "tap": "/dev/fd/7" }] } }
```

- **The client sends one descriptor per number**, in ascending order of the numbers, with the first
  bytes of the request over the Unix socket (`SCM_RIGHTS`). A number that occurs twice is sent once.
  The SDKs do this with their own descriptors 5 and 7. If the count does not match, the response is
  the error `KILN-E0416`.
- **A client without `SCM_RIGHTS`**, such as one in JavaScript, starts
  `kiln relay --socket PATH --pass /dev/fd/N`, writes the request to its standard input, and reads
  the response from its standard output. The relay sends the files in the order of the flags. With
  `--pass network=CARD`, it creates a network, and writes a line with its description before the
  response. With `--pass served=DISK`, it connects to the [disk server](disks.md#disk-servers) of a
  new disk, and with `--pass vhost-user=DEVICE` to the back end of a new [vhost-user
  device](vhost-user.md).
- **The numbers are names within one spec.** They do not have to be valid descriptors in either
  process.
- **A snapshot does not contain the files.** A restore has to replace every field that names a
  descriptor, with a path or another descriptor. `kiln start` needs the same descriptors again.
- **`/dev/fd/N/NAME` is a file in the open directory N.** Only the `layers` of a disk can be such
  files. Links cannot lead out of the directory.
- **The files of a snapshot** can also be open files, each with its own number
  ([restores from open files](snapshots.md#restores-from-open-files)).
- **A layer** or a file of a snapshot must be a regular file that is open for reading only.
- **The files of a disk with [`direct_io`](disks.md#direct-io)** are opened again too. The flags
  of the client's own descriptors never change. If the user of the VM process cannot open an image or
  a layer, the client must open it with `O_DIRECT`.
- **An image** is opened again, if the user of the VM process can open it. Otherwise, Kiln uses the
  descriptor itself. Its lock then belongs to all processes with this descriptor, so a client must not
  pass the same writable descriptor to two VMs. This always applies to an image that is added to a
  running VM, whose process cannot open files.
- **An overlay or the directory of a `temporary_overlay`** is opened again, through `/proc` on Linux.
  The user of the VM process therefore needs read and write access to the file or directory itself,
  but not to its path. All other files need no permissions.
- **`referenced_files` and the socket of a disk server** accept only paths.
- **A tap device** must have the flags `IFF_TAP`, `IFF_NO_PI` and `IFF_VNET_HDR`. Kiln cannot detect
  that `IFF_NO_PI` is missing, because Linux does not report it reliably. The guest then has no
  working network.
- **A vsock socket** must be a listening Unix stream socket, and Kiln does not remove its path.
- **A snapshot directory** and those of its parents can be open directories. Their files must be
  readable by the user of the VM process, and links cannot lead out of the directory. If a disk in
  the snapshot gets a persistent `overlay`, its files become `layers`, such as
  `/dev/fd/5/disk-root`.
- **The socket of a memory server** must be a connected Unix socket of the type `SOCK_SEQPACKET`.
  The VM ends with this connection. Only with a path can it survive
  [a restart of the server](memory-server-protocol.md#restarts).
- **`vsock.host_ports` accepts only paths**, because Kiln opens a connection per guest connection.

### Networks of the client

A Kiln process without privileges, such as one in a jail, cannot create a network for a card with
`backend = "automatic"`. A client with the privileges can create it, and pass its open files in the
request for a new or a restored VM:

```json
{
  "spec": { "networks": [{ "id": "net0", "backend": "automatic", "reach": ["internet"] }] },
  "networks": {
    "net0": { "device": { "fd": 5 }, "rules": { "fd": 6 }, "mtu": 1500, "address": "10.201.0.2" }
  }
}
```

`kiln network create` creates such a network and writes this description, as for a
[fork](forks.md). The numbers have the same meaning as those in `/dev/fd/N`: they are names, and the
client sends the files in ascending order of the numbers.

- **`device`** is the tap device. `other_queues` lists its other queues, one for each further queue
  pair of the card.
- **`rules`** is the owner of the address translation rules.
- **The network exists until all files are closed.** The client can close its copies after the
  response. The VM process keeps its own until it exits, also while the VM is stopped, so the VM can
  be started again.

### Versions

`GET /v1/version` and `kiln version --output json` report the capabilities of this Kiln:

```json
{
  "version": "1.0.0",
  "api": "1.4",
  "features": ["disk", "network.tap", "pause", "confinement.paths"],
  "snapshot_format": { "writes": 4, "reads": [1, 2, 3, 4] },
  "memory_protocol": [1, 2]
}
```

Clients check for features and never compare versions. A feature name never changes its meaning,
and `features` lists only what this process can do on this host. It is empty if no VM can run
there. `memory_protocol` lists the supported versions of the
[memory server protocol](memory-server-protocol.md).

The response of a process that was started with `kiln serve --launch-id ID`, or with this option of
`kiln jail`, also contains `launch_id`. Another process can take the same socket first, so a program
that starts Kiln waits for a response with its own ID. The SDKs do this.

#### Features

| Name | Capability | Requirements besides KVM |
|---|---|---|
| `disk` | File-backed disks | |
| `disk.overlay` | Disks that remain unmodified, with writes going to [an overlay](overlay-format.md) | |
| `disk.temporary-overlay` | An overlay that is removed with its VM (`temporary_overlay`) | |
| `disk.size` | Disks that are larger than their image (`size`), and `disk.resize` for disks with an overlay | |
| `disk.resize` | Resizing disks while the VM runs | |
| `disk.discard` | The guest can [discard sectors](disks.md#discard) of a disk, which frees storage of the host | |
| `disk.queues` | [Several queues](disks.md#queues) for a disk (`queues`) | |
| `disk.direct-io` | Disks that [bypass the page cache of the host](disks.md#direct-io) (`direct_io`) | a file system with direct I/O |
| `disk.server` | Disk images that a [disk server](disks.md#disk-servers) fetches on demand (`server`) | |
| `network.tap` | A network card on an existing tap device | `/dev/net/tun` |
| `network.automatic` | A network created by Kiln (`--net`) | `/dev/net/tun`, `CAP_NET_ADMIN` and `CAP_SYS_ADMIN` |
| `network.passed` | An `automatic` network that [the client creates](#networks-of-the-client), for a process without privileges | the client needs those of `network.automatic` |
| `network.user` | A [userspace network](networks.md#userspace-networking) (`--net backend=user`) | `passt` in `PATH`, except for a card with a `socket`. On macOS, `gvproxy` in `PATH` |
| `network.queues` | [Several queue pairs](networks.md#queues) for a network card (`queues`) | |
| `network.vhost` | [Queues that the host kernel serves](networks.md#vhost-net) (`vhost`) | `/dev/net/tun`, `/dev/vhost-net` |
| `network.reach` | Rules for what [a guest may reach](networks.md) over such a network | |
| `network.reach-names` | [Domain names](networks.md#domain-names) in these rules, such as `github.com` | |
| `share` | [Shared host directories](shared-directories.md), which the guest mounts over virtio-fs | |
| `share.extended-attributes` | [Extended attributes](shared-directories.md#extended-attributes) in these directories (`extended_attributes`) | |
| `share.hotplug` | [Adding and removing these directories](hotplug.md#adding-a-shared-directory) while the VM runs (`lifecycle.hotplug`) | |
| `vhost-user` | [Virtio devices that other processes implement](vhost-user.md) (`vhost_user`) | a back end |
| `vhost-user.hotplug` | [Adding and removing vhost-user devices](hotplug.md#adding-a-vhost-user-device) while the VM runs (`lifecycle.hotplug` and `memory.shared`) | a back end |
| `pmem` | [Images that the guest accesses as memory](pmem.md) (`pmem`) | |
| `pmem.hotplug` | [Adding and removing pmem devices](hotplug.md#adding-a-pmem-device) while the VM runs (`lifecycle.hotplug`) | |
| `host-device` | [PCI devices of the host](pci-passthrough.md) that the guest uses with its own drivers (`host_devices`) | a VFIO driver |
| `metadata` | The guest can read [metadata provided by the host](metadata.md) | |
| `vsock` | Sockets between the guest and programs on the host | |
| `vsock.api` | [Connections to the guest over the API](vsock.md#connections-over-the-api) | |
| `pause` | Pause and resume | |
| `shutdown` | Requesting a guest shutdown | |
| `console` | Client access to the console | |
| `events` | Clients can follow the VM's events | |
| `metrics` | [Metrics](metrics.md) on the VM's activity | |
| `serial.fifo` | Console output to a FIFO | |
| `serial.keep` | A console file that keeps only the newest output | |
| `cpu.profile` | [CPU profiles](cpu-profiles.md), which let a guest move between hosts with different processors | |
| `cpu.nested-virtualization` | [Nested virtualization](nested-virtualization.md), for guests that run VMs themselves | x86-64 only |
| `cpu.hyper-v` | The Hyper-V interface of KVM, for Windows guests (`cpu.hyper_v`) | x86-64 only |
| `cpu.hotplug` | [Changing the number of vCPUs](hotplug.md#vcpus) while the VM runs (`cpu.max`) | |
| `balloon` | The guest can return memory to the host, and report how much it uses | |
| `balloon.reclaim` | The free memory of a guest can be reclaimed at once | |
| `memory.growth` | The guest can receive more memory while it runs, and return it (`memory.max`) | |
| `memory.huge-pages` | [Choosing the pages of the host](memory.md#huge-pages) for the guest memory (`memory.huge_pages`, `memory.prefault`) | |
| `rate-limits` | Per-second limits on disks, networks and console, and on the syncs of pmem devices | |
| `rate-limits.change` | Changing these limits while the VM runs | |
| `hotplug` | [Adding and removing disks, network cards and PCI devices of the host](hotplug.md) while the VM runs (`lifecycle.hotplug`) | |
| `on-stop` | The VM process can stay or exit when the VM has stopped | |
| `deadline` | [Deadlines](deadlines.md) at which Kiln pauses or kills the VM, unless a client extends them (`lifecycle.deadline`) | |
| `restart` | The VM can continue when its guest reboots, and can be started again after it has stopped | |
| `snapshot` | Snapshot, and restore in another process | |
| `snapshot.incremental` | Snapshots containing only the changes since another snapshot | |
| `snapshot.disks` | Snapshots containing the guest's writes to disks with an overlay | |
| `snapshot.disk-server` | Restore with disks from a [disk server](snapshots.md#disks-from-a-server) (`snapshot.disk_server`), and disk servers for `layers` (`layer_server`) | |
| `snapshot.stream` | Snapshots written to a pipe, a socket or a file as a stream, and restored from one | |
| `snapshot.panic` | [Snapshots at a panic](snapshots.md#snapshots-at-a-panic) of the guest (`lifecycle.panic_snapshot`) | |
| `dump` | [Crash dumps](crash-dumps.md), on request and on a panic of the guest (`lifecycle.panic_dump`) | |
| `debugger` | [Debuggers](debugging.md) of the guest kernel, with the remote protocol of GDB | |
| `snapshot.working-set` | A snapshot can list the memory that its guest needs first, and Kiln can record that list | |
| `snapshot.memory-server` | Memory supplied by a memory server | |
| `fork` | Live fork (`lifecycle.forkable`) | |
| `confinement.paths` | A guest that escapes the VM can open no file | Landlock |
| `jail` | Confinement with `kiln jail` | root |

## Errors

Every error states what failed, why, and how to fix it. The command line prints it, and the API
sends the same information as `application/problem+json` (RFC 9457):

```json
{
  "type": "https://github.com/konradasb/kiln/blob/main/docs/errors.md#kiln-e0201",
  "title": "The spec has an unknown field",
  "status": 422,
  "code": "KILN-E0201",
  "detail": "unknown field `disks[0].readonly`",
  "fix": "use `read_only`",
  "pointer": "/disks/0/readonly"
}
```

A code never changes its meaning and is never reused. The first two digits identify the category:

| Codes | Category | HTTP status |
|---|---|---:|
| `E01xx` | The host: KVM, permissions, missing features | 503 |
| `E02xx` | The spec | 422 |
| `E03xx` | A VM's state or name | 404, 409 |
| `E04xx` | Devices and their files | 409, 422 |
| `E05xx` | Snapshots, forks and migration | 409, 422, 502 |
| `E07xx` | The request itself | 400, 404, 405, 413, 426 |
| `E08xx` | The jailer | 503 |
| `E09xx` | The guest and its agent | 504 |
| `E10xx`, `E11xx` | Network connections of commands, and container images | none: only commands report them |
| `E99xx` | A bug in Kiln | 500 |

## Files

The runtime directory is `$XDG_RUNTIME_DIR/kiln`. If that variable is not set, it is `/run/kiln` on
Linux, and `~/.local/state/kiln` on macOS. It contains a directory for each VM:

| File | What it is |
|---|---|
| `lock` | Locked for as long as the VM's process lives |
| `vm.json` | The output of `kiln inspect` |
| `vm.json.fork` | Exists while `kiln fork` changes the VM, or creates it as a child |
| `vm.json.merge` | The merged layer. Exists while `kiln disk merge --vm` replaces the layers of a disk |
| `vm.json.migration` | The destination. Exists during `kiln migrate`, and while the outcome of an interrupted migration is unknown |
| `store` | The path of the [image directory](#container-images-1) with the VM's record and data |
| `waiting` | Exists while a process of `kiln serve --detach` has no VM yet |
| `api.sock` | The VM's API |
| `vsock.sock` | The host end of the VM's vsock, if the spec does not set a path |
| `console.log`, `kiln.log` | The guest's output and Kiln's log |

`vm.json` describes the VM as it was created, and the VM process reports its current state. A VM is
considered running if its API socket responds. A PID proves nothing, because it may have been
reused. `kiln ps` reads these directories, so it works without a daemon, and a VM whose process was
killed is shown as stopped.

Several commands can use the same VM at the same time. `start`, `fork`, `rm`, `device` and the end of
`disk merge` wait for each other, for up to 60 s. Ctrl-C ends a command only once `vm.json` and the
VM process agree. If a command is killed, the next command that uses the VM completes its record. The
files `vm.json.fork`, `vm.json.merge` and `vm.json.migration` of a VM with a record on the disk are
beside this record ([decision 0279](decisions/0279-records-of-interrupted-commands.md)).

On Linux, the runtime directory is in memory. Each background VM therefore also has a record on the disk,
`vms/NAME/vm.json` in the directory of the images (`KILN_IMAGES`). It contains the spec, the runtime
directory, the identity of the process and that of the host. After a restart of the host, the first
command that looks for VMs creates their directories again from the records. Commands with another value of
`KILN_IMAGES` find the record of an existing VM through the file `store`. If this file does not
exist, as for VMs of Kiln 1.0, they use the directory that `KILN_IMAGES` selects.

Both directories are accessible to one user only. A VM started by `kiln run` without `--detach` has
no log files, because it prints to the terminal, and no record, because it ends with its command.
