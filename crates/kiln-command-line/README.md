# kiln-command-line

Implementation of the kiln commands.

**Used by** the program [`kiln`](../kiln/README.md) · **Linux on x86-64 and aarch64**, and macOS on
Apple silicon with fewer features · **`unsafe`** only for forks of the process

## The problem

Firecracker and Cloud Hypervisor have an API socket for each VM, and leave the rest to their users:
starting the process, choosing the paths of sockets and logs, finding running VMs, and removing
files afterwards. Most users solve this with a daemon, which is another program that can fail.

Kiln solves it without a daemon. Each background VM is an independent process, and a directory in
memory is the only shared state:

| Command | Median |
|---|---:|
| `kiln run --detach`, until the guest starts | 9.1 ms |
| `kiln ps`, with one VM | 2.8 ms |
| `kiln ps`, with ten VMs | 3.2 ms |
| `kiln pause` | 3.0 ms |
| `kiln rm --force`, for a running VM | 32.4 ms |

(30 runs of a script on an Intel Pentium J5040, including the start and the end of the `kiln`
process. The VMs have one vCPU, 128 MiB of memory, and no devices.)

## Background

**Unix domain sockets** are local connections with a path in the file system. The permissions of the
path determine who can connect. Besides data, a process can send open file descriptors through them.

**File locks.** `flock` locks an open file. The kernel releases the lock when the last process with
this open file ends, even after a crash. A lock therefore shows reliably whether a process is still
alive. A file with a process ID does not, because the kernel reuses the IDs.

**Signals.** `kill`, Ctrl-C and `systemctl stop` send signals to a process. Without special
handling, a signal ends a VMM immediately, and the guest loses unsaved data.

**Raw mode.** A terminal normally collects a line, prints the typed characters, and converts Ctrl-C
to a signal. In raw mode, it passes every key directly to the program. The console of a guest
requires this mode, because the guest has its own line editing.

## How it works

Three commands have a VM in their own process: `run`, `serve` and `jail`. All others are clients:

```mermaid
flowchart LR
    ps["kiln ps"] -->|lists| directory["runtime directory"]
    stop["kiln stop web"] -->|finds| directory
    stop -->|"HTTP on api.sock"| web
    subgraph web["process of the VM web"]
        control["control thread:<br>API, signals"]
        others["vCPU threads,<br>worker threads"]
    end
    run["kiln run --detach"] -->|starts| web
    run -->|creates| directory
```

### The runtime directory

Each VM has a directory in `$XDG_RUNTIME_DIR/kiln`, or in `/run/kiln`:

```text
/run/kiln/web/
├── vm.json        the VM and its spec, as recorded at the creation
├── store          the path of the image store with its record and data
├── api.sock       the API
├── vsock.sock     the vsock device
├── console.log    the output of the guest, limited to 4 MiB by default
├── kiln.log       the messages of the VM process
└── lock           locked for the lifetime of the VM process
```

- **The name of a VM is the name of its directory.** Creating the directory reserves the name.
- **The lock prevents reuse.** A new VM with the same name can start only after the old process has
  ended and released its disks and networks.
- **A second lock excludes other commands.** `start`, `fork`, `rm`, `device` and `disk merge` change
  a VM in several steps, and lock the directory itself for this time. Two forks at the same time
  therefore record the disks of both.
- **A killed process leaves its directory.** `kiln ps` lists such a VM as stopped, and `kiln start`
  creates it again from `vm.json`.
- **A killed command leaves no VM without a record.** What a command intends is on the disk before its
  request, in `vm.json.fork` or `vm.json.migration`, or the process records itself. The next command
  completes the work ([0279](../../docs/decisions/0279-records-of-interrupted-commands.md)).
- **A restart of the host empties the runtime directory**, which is in memory. Each background VM
  also has a record on the disk, next to the container images. The first command that looks for VMs
  creates their directories again from the records
  ([0221](../../docs/decisions/0221-records-of-background-vms.md)).

### The start of a background VM

```mermaid
sequenceDiagram
    participant C as kiln run --detach
    participant V as VM process
    C->>C: validate the spec, reserve the directory
    C->>V: start kiln serve, with the lock as standard input
    V-->>C: the API socket is ready
    C->>V: create the VM
    V->>V: create the VM, write vm.json and the record
    V->>V: no longer depend on the command
    V-->>C: its state
    C->>C: complete the record
    C->>V: start the VM
    V->>V: confine the threads, run the guest
    V-->>C: running
    C->>C: print the name, exit
```

### The control thread

The main thread of a VM process waits for clients, signals and events of the machine. It never waits
for a single client.

- **Confinement.** Before the guest runs, the thread installs its seccomp filter and its Landlock
  rules, or on macOS a sandbox profile for the process. From then on it cannot open files. A client
  must therefore open the files of a later snapshot, fork or device, and send them as descriptors.
- **Signals.** The first `SIGTERM` presses the power button of the guest. The second one, or the
  time limit in the spec, kills the VM.
- **Events.** The thread records every change of the state, and sends it to the clients that follow
  the VM.

### Remote VMs

A URL in place of a name refers to a VM behind [`kiln expose`](../kiln-tls-gateway/README.md) on
another host. The commands send the same requests, but over TLS instead of the Unix socket.

The VM can also be behind a gateway, whose URL has a path and can end with `/v1/vms/NAME`. Without a
name, the gateway must have exactly one VM at this path. The access token for a gateway is in a
directory with the name of its host, so a command cannot send it to another host by mistake.

### Flags and files

All flags of `kiln run` are fields of the [spec](../kiln-spec/README.md). They are inserted into the
document of the spec file, which is then parsed as a whole. Flags and files therefore have the same
rules and the same error messages. `--set` can change every field, even without a dedicated flag.

### Untrusted guests

A guest that has compromised its VM process can send arbitrary responses to the commands of the
user. The commands therefore take precautions:

- **Text for a terminal is escaped.** Control sequences of a guest cannot change the terminal or
  simulate a command.
- **A confined VM process cannot change `vm.json`.** `kiln start` opens the disks in this file. With
  write access, the process could make Kiln open any file of the user.
- **All waits have a time limit.** An unresponsive VM does not block `kiln ps`.

The output of a guest is not escaped, as with a serial cable: `kiln run`, `kiln console`,
`kiln logs`, `kiln exec` and `kiln attach` print it unchanged.

## How it fails

Each error has a code, and usually a fix. The exit code shows the category:

```console
$ kiln pause db
error: VM `db` does not exist
  fix: list the existing VMs with `kiln ps`
  more: kiln explain KILN-E0302
$ echo $?
4
```

| Event | Result |
|---|---|
| The spec is invalid | Exit code 2, before a process or a directory is created |
| The VM process fails during its start | The error contains the end of its log, and the directory is removed |
| The VM process is killed, or the host restarts | The VM is listed as `stopped (failed)` |
| The record of a VM is damaged | `kiln ps` prints a warning and lists the other VMs. The file stays unchanged, and `kiln rm` removes the VM |
| Ctrl-C ends `create`, `start`, `fork` or `rm` | The command first completes its current step, or undoes it. No process without a VM remains |
| Another command changes the VM | The command waits for up to 60 s, and then exits with code 5 |
| A command fails for one of several VMs | The command continues with the others, and exits with the code of the first failure |
| The guest does not react to the power button | The VM is killed after 10 s, or after the limit in its spec |
| The guest causes many warnings | From each place in the code, at most 10 at once and one per minute afterwards, with the number of dropped ones. After 1,000 messages, one per hour |
| The terminal is closed | The VM shuts down |
| An API client does not read the last responses of an ended VM | The process exits after 5 s |

## Comparison

| | Kiln | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---|---|---|
| Command-line client | in the same program | none | separate program `ch-remote`, with the path of a socket |
| List of VMs, names | yes | no | no |
| Background VMs | `--detach` | left to the user | left to the user |
| Interactive console | `run`, `console` | in the foreground process | in the foreground process, or on a PTY |
| Commands and file copies in a guest | `exec`, `cp` | no | no |
| Terminal of a running program | `attach` | no | no |
| Connections to servers in a guest | `forward` | no | no |
| Error codes with explanations | yes | no | no |
| Check of the host | `doctor` | no | no |

## Map

| File | Contents |
|---|---|
| `lib.rs` | The definition of the command line, and the exit code |
| `deferred_options.rs` | Definition of a command's options only when it is used |
| `shared_options.rs` | Options of all commands, such as `--log`, which only the used command receives |
| `run.rs`, `serve.rs`, `jail.rs` | The commands with a VM in their process |
| `one_vm.rs`, `one_vm/` | The API of the VM in this process: actions, forks, snapshots, changes, devices, metrics |
| `control_thread.rs` | The event loop and confinement |
| `open_file_limit.rs` | The limit of open files of the processes with a VM and of `kiln fork` |
| `signals.rs`, `signals/` | Signals as files: a `signalfd` on Linux, a `kqueue` on macOS |
| `deferred_signals.rs` | The end of a command after Ctrl-C, once it has removed its incomplete files or processes |
| `snapshot.rs`, `snapshot/` | The snapshot commands, and the progress line on the terminal |
| `migrate.rs`, `override_flags.rs` | Live migration, and the flags that replace host resources |
| `background.rs`, `background/` | Background VMs, their forks and their devices |
| `runtime_directory.rs`, `runtime_directory/` | The directories of VMs, their locks, and their records on the disk |
| `named_vm.rs`, `vm_client.rs`, `vm_at_socket.rs`, `remote_vm.rs` | The VM that a command refers to, by name, by the path of its API socket, or by URL |
| `change_state.rs`, `removable.rs` | `start`, `pause`, `resume` and `rm`, and the states in which `rm` removes a VM |
| `metrics.rs`, `state_metrics.rs` | The metrics of several VMs, and those of a VM whose process was killed or does not respond |
| `vm_description.rs`, `field_flags.rs`, `network_flag.rs`, `spec_file.rs`, `absolute_paths.rs` | Specs from flags and files, with absolute paths |
| `output_format.rs`, `printed_names.rs` | Tables, JSON documents, and names that a command prints |
| `terminal.rs`, `terminal_text.rs`, `console.rs` | Raw mode, escaping, and the attached console |
| `session_threads.rs` | The threads for output, input and signals of `console`, `exec` and `attach` |
| `failure.rs` | Errors and exit codes |
| `diagnostics.rs`, `diagnostics/` | The log as text or JSON, and its rate limit |
| `command_trace.rs` | The span of a command, and the start of the trace exporter |
| `doctor.rs`, `doctor/` | Checks of the host, separately for Linux and macOS |
| `host_features.rs`, `host_features/` | The features of this host for `kiln version` and the API |
| `inherited_files.rs`, `relay.rs`, `network.rs` | File descriptors of the caller, and those of new networks, for a spec and for the SDKs |
| Other files | One command each |

**Tests.** `cargo test -p kiln-command-line` parses the command line, and checks every example in
the help and in the documentation. The tests in [`crates/kiln/tests`](../kiln/tests) run the program
with real VMs on a lab host. On macOS, `remote_commands.rs` runs it with a simulated VM.

**Decisions.** [0010](../../docs/decisions/0010-one-spec-for-files-flags-and-api.md) one spec,
[0033](../../docs/decisions/0033-clients-of-a-console.md) consoles,
[0036](../../docs/decisions/0036-the-power-button.md) shutdown,
[0093](../../docs/decisions/0093-file-descriptors-in-place-of-paths.md) file descriptors,
[0110](../../docs/decisions/0110-url-of-a-remote-vm-in-commands.md) remote VMs,
[0118](../../docs/decisions/0118-vsock-over-the-api.md) `exec` and `cp` with remote VMs,
[0141](../../docs/decisions/0141-deferred-signals.md) deferred signals,
[0152](../../docs/decisions/0152-client-commands-on-macos.md) commands on macOS,
[0155](../../docs/decisions/0155-deferred-command-options.md) deferred options,
[0167](../../docs/decisions/0167-networks-for-forks-from-the-sdks.md) networks for the SDKs,
[0198](../../docs/decisions/0198-connections-to-tcp-ports-of-the-guest.md) forwarded ports,
[0221](../../docs/decisions/0221-records-of-background-vms.md) records of VMs,
[0225](../../docs/decisions/0225-clients-of-a-running-program.md) `attach`,
[0226](../../docs/decisions/0226-access-tokens-for-remote-clients.md) access tokens,
[0279](../../docs/decisions/0279-records-of-interrupted-commands.md) records of interrupted commands.
[`docs/INTERFACE.md`](../../docs/INTERFACE.md) specifies the commands and the exit codes.
