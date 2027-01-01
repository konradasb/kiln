<!-- Written by sdk/python/document.py. Do not edit. -->

# Python SDK reference

All public classes and functions of the [Python SDK](../../sdk/python/README.md). The
[guide](README.md) shows the main tasks. The function `help()` of Python prints the same text.

Runs virtual machines with Kiln.

Each VM has its own kiln process, which serves an API on a Unix socket. [`launch`](#launch) starts such a
process, and [`Client`](#Client) connects to an existing one:

```python
import kiln

with kiln.launch("/run/web.sock") as vmm:
    vmm.run(kiln.VmSpec(
        name="web",
        boot=kiln.BootSpec(kernel="/images/vmlinux"),
        memory=kiln.MemorySpec(size="512MiB"),
        disks=[kiln.DiskSpec(path="/images/web.ext4")],
        vsock=kiln.VsockSpec(socket="/run/web.vsock"),
    ))
    # This requires kiln-agent in the guest.
    agent = kiln.Agent("/run/web.vsock")
    print(agent.run(["uname", "-r"], text=True).stdout)
```

[`Client.snapshot`](#Client.snapshot) saves a VM, and [`Client.restore`](#Client.restore) restores it in another process.
[`Client.fork`](#Client.fork) creates clones of a running VM, and [`Client.migrate`](#Client.migrate) moves it to another
host.

[`Client.remote`](#Client.remote) connects to a VM on another host, which `kiln expose` or a gateway serves
over TLS.

All functions are blocking. Programs that use `asyncio` can call them with
`asyncio.to_thread`.

## Index

- [`connect_to_guest()`](#connect_to_guest)
- [`create_networks()`](#create_networks)
- [`launch()`](#launch)
- [`launch_in_jail()`](#launch_in_jail)
- [`parse_size()`](#parse_size)
- [`AccessDeniedError`](#AccessDeniedError)
- [`Agent`](#Agent): [`.wait_until_ready()`](#Agent.wait_until_ready), [`.run()`](#Agent.run), [`.start()`](#Agent.start), [`.copy_in()`](#Agent.copy_in), [`.write_file()`](#Agent.write_file), [`.copy_out()`](#Agent.copy_out), [`.connect()`](#Agent.connect)
- [`AgentError`](#AgentError)
- [`AgentTooOldError`](#AgentTooOldError)
- [`BalloonOverrides`](#BalloonOverrides)
- [`BalloonSpec`](#BalloonSpec)
- [`BalloonStatus`](#BalloonStatus)
- [`BootOverrides`](#BootOverrides)
- [`BootSpec`](#BootSpec)
- [`Child`](#Child)
- [`ChildNetwork`](#ChildNetwork): [`.close()`](#ChildNetwork.close)
- [`Client`](#Client): [`.remote()`](#Client.remote), [`.with_trace_context()`](#Client.with_trace_context), [`.create()`](#Client.create), [`.run()`](#Client.run), [`.restore()`](#Client.restore), [`.vms()`](#Client.vms), [`.vm()`](#Client.vm), [`.start()`](#Client.start), [`.shutdown()`](#Client.shutdown), [`.stop()`](#Client.stop), [`.pause()`](#Client.pause), [`.resume()`](#Client.resume), [`.update()`](#Client.update), [`.balloon()`](#Client.balloon), [`.reclaim_memory()`](#Client.reclaim_memory), [`.delete()`](#Client.delete), [`.version()`](#Client.version), [`.metrics()`](#Client.metrics), [`.events()`](#Client.events), [`.wait()`](#Client.wait), [`.console()`](#Client.console), [`.debugger()`](#Client.debugger), [`.connect_to_guest()`](#Client.connect_to_guest), [`.agent()`](#Client.agent), [`.snapshot()`](#Client.snapshot), [`.stream_snapshot()`](#Client.stream_snapshot), [`.create_dump()`](#Client.create_dump), [`.record_working_set()`](#Client.record_working_set), [`.fork()`](#Client.fork), [`.migrate()`](#Client.migrate), [`.add_disk()`](#Client.add_disk), [`.use_merged_layer()`](#Client.use_merged_layer), [`.merge_unlisted_layers()`](#Client.merge_unlisted_layers), [`.add_network()`](#Client.add_network), [`.add_share()`](#Client.add_share), [`.add_vhost_user()`](#Client.add_vhost_user), [`.add_pmem()`](#Client.add_pmem), [`.add_host_device()`](#Client.add_host_device), [`.remove_disk()`](#Client.remove_disk), [`.remove_network()`](#Client.remove_network), [`.remove_share()`](#Client.remove_share), [`.remove_vhost_user()`](#Client.remove_vhost_user), [`.remove_pmem()`](#Client.remove_pmem), [`.remove_host_device()`](#Client.remove_host_device)
- [`Command`](#Command): [`.close()`](#Command.close), [`.wait()`](#Command.wait), [`.send_signal()`](#Command.send_signal), [`.resize()`](#Command.resize)
- [`ConnectionLostError`](#ConnectionLostError)
- [`CopyTooLargeError`](#CopyTooLargeError)
- [`CpuArchitecture`](#CpuArchitecture)
- [`CpuLevel`](#CpuLevel)
- [`CpuProfile`](#CpuProfile)
- [`CpuSignature`](#CpuSignature)
- [`CpuSpec`](#CpuSpec)
- [`CpuUpdate`](#CpuUpdate)
- [`CpuVendor`](#CpuVendor)
- [`Credentials`](#Credentials)
- [`DeadlineAction`](#DeadlineAction)
- [`DeadlineSpec`](#DeadlineSpec)
- [`DiskFormat`](#DiskFormat)
- [`DiskOverrides`](#DiskOverrides)
- [`DiskServerSpec`](#DiskServerSpec)
- [`DiskSpec`](#DiskSpec)
- [`DiskUpdate`](#DiskUpdate)
- [`Dump`](#Dump)
- [`ErrorCode`](#ErrorCode)
- [`Event`](#Event)
- [`EventType`](#EventType)
- [`ForkedChild`](#ForkedChild)
- [`Forks`](#Forks)
- [`GuestConnection`](#GuestConnection): [`.settimeout()`](#GuestConnection.settimeout), [`.gettimeout()`](#GuestConnection.gettimeout), [`.recv()`](#GuestConnection.recv), [`.recv_into()`](#GuestConnection.recv_into), [`.send()`](#GuestConnection.send), [`.sendall()`](#GuestConnection.sendall), [`.shutdown()`](#GuestConnection.shutdown), [`.makefile()`](#GuestConnection.makefile), [`.close()`](#GuestConnection.close)
- [`GuestConnectionResetError`](#GuestConnectionResetError)
- [`GuestFileNotFoundError`](#GuestFileNotFoundError)
- [`GuestMemoryUse`](#GuestMemoryUse)
- [`GuestPermissionError`](#GuestPermissionError)
- [`HostDeviceSpec`](#HostDeviceSpec)
- [`HostProcess`](#HostProcess)
- [`HugePages`](#HugePages)
- [`InvalidResponseError`](#InvalidResponseError)
- [`IoOverrides`](#IoOverrides)
- [`IoSpec`](#IoSpec)
- [`Jail`](#Jail): [`.path()`](#Jail.path), [`.arguments()`](#Jail.arguments)
- [`KilnError`](#KilnError)
- [`LaunchError`](#LaunchError)
- [`LayerCounts`](#LayerCounts)
- [`LayerServerSpec`](#LayerServerSpec)
- [`LifecycleOverrides`](#LifecycleOverrides)
- [`LifecycleSpec`](#LifecycleSpec)
- [`LifecycleUpdate`](#LifecycleUpdate)
- [`MemoryLoad`](#MemoryLoad)
- [`MemoryOverrides`](#MemoryOverrides)
- [`MemorySpec`](#MemorySpec)
- [`MemoryState`](#MemoryState)
- [`MemoryUpdate`](#MemoryUpdate)
- [`NetworkBackend`](#NetworkBackend)
- [`NetworkError`](#NetworkError)
- [`NetworkOverrides`](#NetworkOverrides)
- [`NetworkSpec`](#NetworkSpec)
- [`NetworkUpdate`](#NetworkUpdate)
- [`NotConnectedError`](#NotConnectedError)
- [`NotPossibleRemotelyError`](#NotPossibleRemotelyError)
- [`OnDiskTimeout`](#OnDiskTimeout)
- [`OnPanic`](#OnPanic)
- [`OnReboot`](#OnReboot)
- [`OnStop`](#OnStop)
- [`OutputTooLargeError`](#OutputTooLargeError)
- [`Overlay`](#Overlay)
- [`PmemOverrides`](#PmemOverrides)
- [`PmemSpec`](#PmemSpec)
- [`PmemUpdate`](#PmemUpdate)
- [`PortClosedError`](#PortClosedError)
- [`Problem`](#Problem)
- [`ProblemError`](#ProblemError)
- [`Process`](#Process): [`.kill()`](#Process.kill)
- [`RateLimitSpec`](#RateLimitSpec)
- [`ReceiveVm`](#ReceiveVm)
- [`SavedClock`](#SavedClock)
- [`SerialOutput`](#SerialOutput)
- [`SerialOverrides`](#SerialOverrides)
- [`SerialSpec`](#SerialSpec)
- [`SerialUpdate`](#SerialUpdate)
- [`ShareOverrides`](#ShareOverrides)
- [`ShareSpec`](#ShareSpec)
- [`Sink`](#Sink): [`.write()`](#Sink.write)
- [`Snapshot`](#Snapshot)
- [`SnapshotFormats`](#SnapshotFormats)
- [`Source`](#Source): [`.read()`](#Source.read)
- [`SpecOverrides`](#SpecOverrides)
- [`Stop`](#Stop)
- [`StopReason`](#StopReason)
- [`TerminalSize`](#TerminalSize)
- [`TokenCredentials`](#TokenCredentials)
- [`UpdateVm`](#UpdateVm)
- [`Version`](#Version)
- [`VhostUserOverrides`](#VhostUserOverrides)
- [`VhostUserSpec`](#VhostUserSpec)
- [`VhostUserType`](#VhostUserType)
- [`Vm`](#Vm)
- [`VmCpu`](#VmCpu)
- [`VmDeadline`](#VmDeadline)
- [`VmDisk`](#VmDisk)
- [`VmMemory`](#VmMemory)
- [`VmSpec`](#VmSpec)
- [`VmState`](#VmState)
- [`VsockOverrides`](#VsockOverrides)
- [`VsockSpec`](#VsockSpec)
- [`WorkingSet`](#WorkingSet)

## Functions

<a name="connect_to_guest"></a>
### connect_to_guest()

```python
connect_to_guest(
    vsock: str | os.PathLike[str],
    port: int,
    *,
    timeout: float | None = None,
) -> socket.socket
```

Connects to a vsock port of a guest through the socket in `VsockSpec.socket`.

This retries until a program in the guest listens on the port. After the timeout, in seconds, it
raises a [`PortClosedError`](#PortClosedError) if the guest is running, and a `TimeoutError` if
the guest does not respond. The timeout does not apply to the established connection.

For a VM on another host, use [`Client.connect_to_guest`](#Client.connect_to_guest).

<a name="create_networks"></a>
### create_networks()

```python
create_networks(
    card: NetworkSpec,
    count: int = 1,
    *,
    command: Sequence[str] = ('kiln',),
) -> list[ChildNetwork]
```

Creates networks for a network card with the backend `automatic` or `user`.

The children of a fork need them, for example:

```python
card = client.vm("web").spec.networks[0]
networks = kiln.create_networks(card, 2)
children = [
    kiln.Child(f"web-{index}", f"/run/web-{index}.sock", networks={card.id: network})
    for index, network in enumerate(networks)
]
client.fork("web", children)
for network in networks:
    network.close()
```

This runs the `kiln` program, which needs the same privileges as for a VM with this network. A
network exists until all of its files are closed. A VM has its own copies of them, so close the
networks after the fork.

A `user` network publishes the `ports` of the card. The parent of a fork still uses its
ports, so remove or change them for a child, and create one network at a time.

Parameters:

- `card`: The network card.
- `count`: The number of networks.
- `command`: The program, and arguments that precede those of this function.

Exceptions:

- `NetworkError`: The networks cannot be created.

<a name="launch"></a>
### launch()

```python
launch(
    socket: str | os.PathLike[str],
    *,
    command: Sequence[str] = ('kiln',),
    patience: float = 10,
    timeout: float | None = None,
    **options: Any,
) -> Process
```

Starts a Kiln process with an API socket, and waits until it accepts connections.

The standard output receives the output of the guest, unless the spec says otherwise.

If another process listens on the socket, this waits for up to 500 ms, because a killed process
can release its socket late. Then it raises a [`LaunchError`](#LaunchError).

The program must have the version of this package or a later one.

Parameters:

- `socket`: The path of the API socket, which Kiln creates.
- `command`: The program, and arguments that precede those of this function.
- `patience`: The time limit for the start in seconds. The start normally takes some milliseconds.
- `timeout`: The timeout of the client.
- `options`: Further arguments for `subprocess.Popen`, such as `stdout`, `env` or `user`. Without `stderr`, a [`LaunchError`](#LaunchError) contains the messages of Kiln.

<a name="launch_in_jail"></a>
### launch_in_jail()

```python
launch_in_jail(
    jail: Jail,
    *,
    command: Sequence[str] = ('kiln',),
    patience: float = 10,
    timeout: float | None = None,
    **options: Any,
) -> Process
```

Starts a Kiln process in a jail, and waits until its API is available.

This requires root privileges, which the process drops before it serves the API. The process ID
stays the same.

Parameters:

- `jail`: The jail.
- `command`: The program, and arguments that precede those of the jail.
- `patience`: The time limit for the start in seconds.
- `timeout`: The timeout of the client.
- `options`: Further arguments for `subprocess.Popen`, as with [`launch`](#launch).

<a name="parse_size"></a>
### parse_size()

```python
parse_size(text: str) -> int
```

Returns the number of bytes in a size such as `512MiB`.

## Classes

<a name="AccessDeniedError"></a>
### class AccessDeniedError

```python
class AccessDeniedError(KilnError)
```

The server of a remote VM refused the access token or the certificate of the client.

<a name="Agent"></a>
### class Agent

```python
Agent(vsock: str | os.PathLike[str], *, patience: float = 10)
```

A client of the program `kiln-agent` in a guest, which the guest must start itself.

The guest is not trusted. Its responses can have any content, but they are never written to a
path that the caller did not specify.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="Agent.vsock"></a>`vsock` | `str \| None` | The path of the vsock socket, or None if the agent is reached over the API. |
| <a name="Agent.patience"></a>`patience` |  | The time limit in seconds for the agent to start. |

<a name="Agent.wait_until_ready"></a>
#### Agent.wait_until_ready()

```python
wait_until_ready() -> None
```

Waits until the agent accepts connections.

<a name="Agent.run"></a>
#### Agent.run()

```python
run(
    command: Sequence[str],
    *,
    input: str | bytes | None = None,
    env: Mapping[str, str] | None = None,
    cwd: str | None = None,
    user: str | None = None,
    check: bool = False,
    timeout: float | None = None,
    max_output: int | None = MAX_OUTPUT,
    text: bool = False,
) -> subprocess.CompletedProcess[Any]
```

Runs a command in the guest until it has ended, like `subprocess.run`.

The result contains the whole output, which is kept in memory. If a signal killed the
command, `returncode` is the negative number of the signal.

Parameters:

- `command`: The program, as a path or a name to look up in `PATH`, and its arguments. Pipes and variables require a shell: `["sh", "-c", "ls | wc -l"]`.
- `input`: The standard input.
- `env`: Environment variables in addition to `PATH`, `HOME`, `USER`, `LOGNAME` and `TERM`, which the agent sets.
- `cwd`: The working directory. The default is the home directory of the user.
- `user`: The user in the guest: a name or an ID, optionally with a group, such as `1000:1000`. The default is root.
- `check`: Whether to raise a `subprocess.CalledProcessError` if the command fails.
- `timeout`: The time limit in seconds. After that, the command is killed, and a `subprocess.TimeoutExpired` is raised.
- `max_output`: The maximum size in bytes of the standard output and the standard error together. The default is 16 MiB, and None means no limit. If the command writes more, it is killed, and a [`OutputTooLargeError`](#OutputTooLargeError) with the first part of the output is raised.
- `text`: Whether the input and the output are UTF-8 text instead of bytes.

<a name="Agent.start"></a>
#### Agent.start()

```python
start(
    command: Sequence[str],
    *,
    stdin: Source | None = None,
    stdout: Sink | None = None,
    stderr: Sink | None = None,
    env: Mapping[str, str] | None = None,
    cwd: str | None = None,
    user: str | None = None,
    terminal: TerminalSize | None = None,
    max_output: int | None = None,
) -> Command
```

Starts a command in the guest, and returns without waiting for its end.

Threads of this program read the input from a file and write the output to files. Output for
None is discarded. With a terminal, all output goes to `stdout`. The other arguments are
those of [`Agent.run`](#Agent.run). If the program does not exist, [`Command.wait`](#Command.wait) raises the error.

The output is unlimited by default. If a command writes more than `max_output` bytes to
`stdout` and `stderr` together, it is killed, and [`Command.wait`](#Command.wait) raises a
[`OutputTooLargeError`](#OutputTooLargeError).

<a name="Agent.copy_in"></a>
#### Agent.copy_in()

```python
copy_in(source: str | os.PathLike[str], target: str, *, timeout: float | None = None) -> None
```

Copies a file or a directory tree into the guest.

If `target` is an existing directory, the copy is created in it, as with `cp`. Links in
a directory are copied as links. After an error, a part of the copy may exist.

<a name="Agent.write_file"></a>
#### Agent.write_file()

```python
write_file(
    path: str,
    content: str | bytes,
    *,
    mode: int = 420,
    timeout: float | None = None,
) -> None
```

Writes a file in the guest with this content and these permissions.

The umask of the guest agent, usually `0o022`, removes some of the permissions. Text is
written in UTF-8. An existing file is replaced. The directory must exist. After an error, a
part of the file may exist. To read a file, [`Agent.run`](#Agent.run) `cat`.

<a name="Agent.copy_out"></a>
#### Agent.copy_out()

```python
copy_out(
    source: str,
    target: str | os.PathLike[str],
    *,
    timeout: float | None = None,
    max_size: int | None = None,
) -> None
```

Copies a file or a directory tree from the guest.

If `target` is an existing directory, the copy is created in it, as with `cp`. After an
error, a part of the copy may exist.

The guest determines the amount of data, which is unlimited by default. `max_size` limits
it in bytes: the content of all files, and 4 KiB for each file, directory and link in a
copied directory. A larger copy raises a [`CopyTooLargeError`](#CopyTooLargeError).

Links in a directory are copied as links, whose targets can be any path. This method itself
does not follow links out of the copied directory.

<a name="Agent.connect"></a>
#### Agent.connect()

```python
connect(port: int) -> GuestConnection
```

Connects to a TCP port on the loopback address of the guest.

The guest needs no network card, but its loopback interface must be up. This waits until the
agent is ready and a program listens on the port, up to the time limit `patience`. It then
raises a [`PortClosedError`](#PortClosedError). An older agent causes a
[`AgentTooOldError`](#AgentTooOldError).

The established connection has no time limit by default. For example, with
`http.client`:

```python
client = http.client.HTTPConnection("localhost")
client.sock = agent.connect(8080)
client.request("GET", "/")
```

<a name="AgentError"></a>
### class AgentError

```python
class AgentError(KilnError)
```

The guest agent refused a request, or its response is invalid.

<a name="AgentTooOldError"></a>
### class AgentTooOldError

```python
class AgentTooOldError(AgentError)
```

The guest agent is from a release without this operation.

Replace the program `kiln-agent` in the image of the guest.

<a name="BalloonOverrides"></a>
### class BalloonOverrides

```python
BalloonOverrides(*, size: str | None = None)
```

Changed settings of the balloon.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="BalloonOverrides.size"></a>`size` | `str \| None` | The new target size of the balloon. |

<a name="BalloonSpec"></a>
### class BalloonSpec

```python
BalloonSpec(*, deflate_on_oom: bool = True, free_page_reporting: bool = True, size: str = '0B')
```

The memory balloon of a VM.

The host reclaims the memory that the guest puts into the balloon or reports as free.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="BalloonSpec.deflate_on_oom"></a>`deflate_on_oom` | `bool` | Whether the guest takes memory back from the balloon before its kernel kills a process for lack of memory. |
| <a name="BalloonSpec.free_page_reporting"></a>`free_page_reporting` | `bool` | Whether the guest continuously reports free memory to the host. The guest can use that memory again at any time. |
| <a name="BalloonSpec.size"></a>`size` | `str` | The target size of the balloon, a multiple of 4KiB. The guest cannot use this memory, except through `deflate_on_oom`. The size can be changed while the VM runs. |

<a name="BalloonStatus"></a>
### class BalloonStatus

```python
BalloonStatus(*, actual_size: str, guest: GuestMemoryUse | None = None, size: str)
```

The state of a VM's balloon.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="BalloonStatus.actual_size"></a>`actual_size` | `str` | The size that the guest has reported. |
| <a name="BalloonStatus.guest"></a>`guest` | `GuestMemoryUse \| None` | The guest's memory statistics. Absent if the guest is not running or has not answered in time. |
| <a name="BalloonStatus.size"></a>`size` | `str` | The target size, as in the spec. |

<a name="BootOverrides"></a>
### class BootOverrides

```python
BootOverrides(
    *,
    firmware: str | None = None,
    initramfs: str | None = None,
    kernel: str | None = None,
)
```

Changed paths of the boot images, which are used when the VM starts again.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="BootOverrides.firmware"></a>`firmware` | `str \| None` | The path of the UEFI firmware. |
| <a name="BootOverrides.initramfs"></a>`initramfs` | `str \| None` | The path of the initramfs. |
| <a name="BootOverrides.kernel"></a>`kernel` | `str \| None` | The path of the kernel. |

<a name="BootSpec"></a>
### class BootSpec

```python
BootSpec(
    *,
    arguments: str | None = None,
    extra_arguments: str | None = None,
    firmware: str | None = None,
    initramfs: str | None = None,
    kernel: str | None = None,
)
```

The boot images and the kernel command line.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="BootSpec.arguments"></a>`arguments` | `str \| None` | The kernel command line. By default, Kiln generates it from the devices of the VM, and appends the one in a unified kernel image. |
| <a name="BootSpec.extra_arguments"></a>`extra_arguments` | `str \| None` | Arguments that are appended to the kernel command line. |
| <a name="BootSpec.firmware"></a>`firmware` | `str \| None` | UEFI firmware to start instead of a kernel: `CLOUDHV.fd` of EDK2, or `rust-hypervisor-firmware`. It starts the boot loader of the first bootable disk, which selects the kernel and its arguments. Only for x86-64. |
| <a name="BootSpec.initramfs"></a>`initramfs` | `str \| None` | The initial RAM filesystem. It replaces the one in a unified kernel image. |
| <a name="BootSpec.kernel"></a>`kernel` | `str \| None` | The kernel: an ELF file such as `vmlinux`, or a `bzImage`. On aarch64, a file in the format `Image`, which can be compressed. On both, also a unified kernel image. Required without `firmware`. |

<a name="Child"></a>
### class Child

```python
Child(
    name: str,
    socket: str | os.PathLike[str],
    vsock: str | os.PathLike[str] | None = None,
    cid: int | None = None,
    networks: Mapping[str, ChildNetwork] = dict(),
    disks: Mapping[str, Overlay] = dict(),
    metadata: Mapping[str, Any] | None = None,
    stdin: int | None = None,
    stdout: int | None = None,
    stderr: int | None = None,
    keep_output: str | None = None,
)
```

A VM that [`Client.fork`](#Client.fork) creates.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="Child.name"></a>`name` | `str` | The name of the child. |
| <a name="Child.socket"></a>`socket` | `str \| os.PathLike[str]` | The path of the API socket of the child. The fork creates the socket, and removes it if the child is not created. The caller must remove it afterwards. |
| <a name="Child.vsock"></a>`vsock` | `str \| os.PathLike[str] \| None` | The path of the socket for connections from the host to the guest. It is required if the parent has one. The fork creates and removes it like `socket`. |
| <a name="Child.cid"></a>`cid` | `int \| None` | The vsock context ID of the guest. The default is a random one. |
| <a name="Child.networks"></a>`networks` | `Mapping[str, ChildNetwork]` | The new backend of each network card of the parent, by ID. |
| <a name="Child.disks"></a>`disks` | `Mapping[str, Overlay]` | The new overlays, by disk ID. For each missing disk, the fork creates an overlay of the same kind as that of the parent: a temporary one in the same directory, or a file next to the old one, such as `web.overlay.1`. This program must be able to read the old one, and checks that the file is an overlay, because the parent's process reports the path. If you do not trust its guest, specify the new overlays yourself. |
| <a name="Child.metadata"></a>`metadata` | `Mapping[str, Any] \| None` | The document that the guest can read about itself. The default is that of the parent. |
| <a name="Child.stdin"></a>`stdin` | `int \| None` | The standard input of the process. The default is that of the parent. |
| <a name="Child.stdout"></a>`stdout` | `int \| None` | The standard output of the process. The default is that of the parent. It receives the output of the guest, unless the parent has no console. |
| <a name="Child.stderr"></a>`stderr` | `int \| None` | The standard error of the process, which receives the error messages of Kiln. The default is that of the parent. |
| <a name="Child.keep_output"></a>`keep_output` | `str \| None` | The amount of the newest output that `stdout` keeps, such as `4MiB`, if it is a file. |

<a name="ChildNetwork"></a>
### class ChildNetwork

```python
ChildNetwork(
    tap: str | None = None,
    device: int | None = None,
    other_queues: Sequence[int] = (),
    mtu: int | None = None,
    address: str | None = None,
    rules: int | None = None,
    ports: Sequence[str] = (),
    vhost: Sequence[int] = (),
)
```

The backend of a network card of a child.

The guest keeps its addresses, so this must be another network than that of the parent.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="ChildNetwork.tap"></a>`tap` | `str \| None` | The name of a tap device in the network namespace of this program. The fork opens it, unless `device` is set. |
| <a name="ChildNetwork.device"></a>`device` | `int \| None` | An open tap device with a header of 12 bytes before each frame, for example from another namespace. If the parent has a `user` network, this is a stream socket that is connected to passt with an MTU of 65520. |
| <a name="ChildNetwork.other_queues"></a>`other_queues` | `Sequence[int]` | The files of the other queues of `device`, if the network card has several `queues`. |
| <a name="ChildNetwork.mtu"></a>`mtu` | `int \| None` | The MTU of `device` in bytes. It must equal that of the parent. |
| <a name="ChildNetwork.address"></a>`address` | `str \| None` | The address of the guest as seen from the host, if there is one. |
| <a name="ChildNetwork.rules"></a>`rules` | `int \| None` | A file that the child keeps open as long as it uses the network, such as the socket that owns the packet filter rules of the host. |
| <a name="ChildNetwork.ports"></a>`ports` | `Sequence[str]` | The ports of the host that passt forwards to the guest. |
| <a name="ChildNetwork.vhost"></a>`vhost` | `Sequence[int]` | Open files of `/dev/vhost-net`, one for each queue of `device`, if the network card has `vhost`. Without them, Kiln serves the card of a child itself. The fork opens these files for the device in `tap`. Such a file keeps the memory of the child allocated, so close it after the fork, and use it for only one VM. |

<a name="ChildNetwork.close"></a>
#### ChildNetwork.close()

```python
close() -> None
```

Closes all files of the network. VMs that use the network keep it.

<a name="Client"></a>
### class Client

```python
Client(socket: StrPath, *, timeout: float | None = None)
```

A client of a Kiln process on this host or on another one.

Each request uses its own connection, so a client does not need to be closed. A client can be
used by several threads. [`launch`](#launch) starts a process, and [`Client.remote`](#Client.remote) connects to
another host. The socket of a VM that `kiln run --detach` has created is
`$XDG_RUNTIME_DIR/kiln/NAME/api.sock` or `/run/kiln/NAME/api.sock`.

If the socket belongs to a user other than root and the current one, its process must have this
user. The path may contain a symbolic link only if root or the current user controls the link.
Otherwise requests raise a [`NotConnectedError`](#NotConnectedError).

A request that exceeds the timeout raises a `TimeoutError`. The operation may
nevertheless have taken effect.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="Client.socket"></a>`socket` | `str \| None` | The path of the socket, or None if the VM is on another host. |
| <a name="Client.timeout"></a>`timeout` |  | The time limit for a request in seconds, if there is one. |

<a name="Client.remote"></a>
#### Client.remote()

```python
remote(
    address: str,
    credentials: Credentials | TokenCredentials,
    *,
    timeout: float | None = None,
) -> Client
```

Returns the client of a VM on another host.

`kiln expose` serves the VM there, or a gateway that serves several VMs.

This reads the credentials, but does not connect yet:

```python
client = kiln.Client.remote("10.0.0.2:7443", kiln.Credentials(
    certificate="client.pem", key="client.key", host_authority="clients.pem",
))
```

All paths in requests are those of the host of the VM, except for the directory of
[`Client.snapshot`](#Client.snapshot). A TCP connection cannot carry open files. Requests that need them raise
a [`NotPossibleRemotelyError`](#NotPossibleRemotelyError): [`Client.fork`](#Client.fork), [`Client.migrate`](#Client.migrate),
[`Client.record_working_set`](#Client.record_working_set), the addition of devices, the merge of disk layers, and paths
such as `/dev/fd/5`. If the host refuses the certificate of the client, the first request
raises a [`ConnectionLostError`](#ConnectionLostError).

A gateway can identify its clients by access tokens instead:

```python
client = kiln.Client.remote("https://gateway.example/team", kiln.TokenCredentials(
    token=Path("/run/secrets/kiln-token").read_text(),
))
```

The client sends the token with each request, only to this host and only over TLS. It never
follows a redirection. If the gateway refuses the token, a request raises an
[`AccessDeniedError`](#AccessDeniedError). A client keeps its token, so create another client for a new
one.

Parameters:

- `address`: The host, as a name or an IP address, and the port. A URL with `https://` can also have a path, which precedes that of the API. Its default port is 443.
- `credentials`: The certificates and the key, or an access token.
- `timeout`: The time limit for each request, in seconds.

<a name="Client.with_trace_context"></a>
#### Client.with_trace_context()

```python
with_trace_context(traceparent: str) -> Client
```

Returns a client for the same process whose requests belong to a trace of OpenTelemetry.

An invalid value has no effect, as the specification requires. How the `kiln` process
exports its spans is in https://github.com/konradasb/kiln/blob/main/docs/tracing.md.

Parameters:

- `traceparent`: The context of the current span, in the format of the HTTP header `traceparent` of W3C Trace Context.

<a name="Client.create"></a>
#### Client.create()

```python
create(spec: VmSpec, *, networks: Mapping[str, ChildNetwork] | None = None) -> Vm
```

Creates a VM without starting it. Each Kiln process runs at most one VM.

A path such as `/dev/fd/5`, which is also valid as the `tap` of a network card, refers
to file descriptor 5 of this process. Kiln receives the open file, so it does not need
permission to open it. A layer of a disk can also be a file in an open directory, such as
`/dev/fd/5/base.layer`.

Parameters:

- `spec`: The spec of the VM.
- `networks`: Networks of [`create_networks`](#create_networks) with the backend `automatic`, by the ID of the network card. A process in a jail cannot create such a network itself. The VM has its own copies of the files, so close the networks afterwards.

<a name="Client.run"></a>
#### Client.run()

```python
run(spec: VmSpec, *, networks: Mapping[str, ChildNetwork] | None = None) -> Vm
```

Creates a VM and starts it. The arguments are those of [`Client.create`](#Client.create).

<a name="Client.restore"></a>
#### Client.restore()

```python
restore(
    directory: StrPath,
    *,
    parents: Sequence[StrPath] = (),
    files: Mapping[str, str] | None = None,
    overrides: SpecOverrides | None = None,
    networks: Mapping[str, ChildNetwork] | None = None,
    load: MemoryLoad = MemoryLoad.LAZY,
    memory_server: StrPath | None = None,
    memory_timeout: float | None = None,
    disk_server: LayerServerSpec | None = None,
    clock: SavedClock = SavedClock.CATCH_UP,
    paused: bool = False,
) -> Vm
```

Restores a VM from the snapshot in a directory, in the process of this client.

The VM has the name and the paths of the saved one, except for those in the overrides. A
snapshot can be restored any number of times, if each VM has its own overlays, networks and
sockets.

Parameters:

- `directory`: The path of the snapshot. It can also be a file or a named pipe with a stream of [`Client.stream_snapshot`](#Client.stream_snapshot). `/dev/fd/N` is an open directory or file of this program. A stream must be a full snapshot in which each disk has a temporary overlay, and is read to its end before the VM exists.
- `parents`: The directories of all ancestors of an incremental snapshot, up to a full one, in any order. `/dev/fd/N` is an open directory of this program.
- `files`: Open files of this program in place of files of the snapshot and its parents, for example if the user of the Kiln process cannot read these. Each key is the path of a file in one of the directories, such as `/snapshots/web/memory`, and each value is an open file, such as `/dev/fd/5`. The files must be regular ones that are open for reading only. Kiln opens all other files of the snapshots by their paths.
- `overrides`: The settings that differ from those of the saved VM.
- `networks`: Networks of [`create_networks`](#create_networks), as for [`Client.create`](#Client.create).
- `load`: When the memory is loaded. With lazy loading, the guest runs immediately, and the snapshot must stay unchanged during the lifetime of the VM.
- `memory_server`: The socket of a memory server, from which to load the memory. `/dev/fd/N` is an open connection of this program to the server. The directory then needs only the file `state`.
- `memory_timeout`: The time limit in seconds for the memory server to deliver a page that the guest waits for. The default is one minute. After that, the VM is killed.
- `disk_server`: A disk server, from which to read the disks in the snapshot and its parents on demand. The directories then need not contain the files of the disks. The file of the disk `root` in the snapshot `ID` is the image `ID/disk-root`. The VM and its later snapshots need these images as long as they exist.
- `clock`: Whether the clock of the guest includes the time since the snapshot.
- `paused`: Whether the VM stays paused until [`Client.resume`](#Client.resume) is called.

<a name="Client.vms"></a>
#### Client.vms()

```python
vms() -> list[Vm]
```

Returns all VMs of the process, which are at most one.

<a name="Client.vm"></a>
#### Client.vm()

```python
vm(name: str) -> Vm
```

Returns the VM with this name.

<a name="Client.start"></a>
#### Client.start()

```python
start(name: str) -> Vm
```

Starts a new or stopped VM.

<a name="Client.shutdown"></a>
#### Client.shutdown()

```python
shutdown(name: str) -> Vm
```

Presses the ACPI power button of a VM.

The guest may take its time or ignore the request. [`Client.wait`](#Client.wait) waits until the VM has
stopped.

<a name="Client.stop"></a>
#### Client.stop()

```python
stop(name: str) -> Vm
```

Kills a VM immediately, without a shutdown of the guest. The VM can be started again.

<a name="Client.pause"></a>
#### Client.pause()

```python
pause(name: str) -> Vm
```

Pauses a running VM. Its devices complete outstanding requests.

<a name="Client.resume"></a>
#### Client.resume()

```python
resume(name: str) -> Vm
```

Resumes a paused VM.

<a name="Client.update"></a>
#### Client.update()

```python
update(name: str, update: UpdateVm) -> Vm
```

Changes the settings of a VM. Missing settings stay unchanged.

Only the deadline of a stopped VM can change.

<a name="Client.balloon"></a>
#### Client.balloon()

```python
balloon(name: str) -> BalloonStatus
```

Returns the state of the balloon of a VM, with memory statistics of the guest.

<a name="Client.reclaim_memory"></a>
#### Client.reclaim_memory()

```python
reclaim_memory(name: str) -> str
```

Reclaims all free memory of a guest, for example before a snapshot or a fork.

Returns the amount of host memory that was freed, such as `"412MiB"`. It is `"0B"` if
the driver of the guest has no free page hinting. The guest must be running and have a
balloon.

<a name="Client.delete"></a>
#### Client.delete()

```python
delete(name: str) -> None
```

Kills and removes a VM. Its process then exits.

<a name="Client.version"></a>
#### Client.version()

```python
version() -> Version
```

Returns the version of Kiln and its features on this host.

Prefer a feature check, such as `"fork" in client.version().features`, to a comparison of
versions, because the features also depend on the host.

<a name="Client.metrics"></a>
#### Client.metrics()

```python
metrics() -> str
```

Returns the metrics of the VMs in the text format of Prometheus.

https://github.com/konradasb/kiln/blob/main/docs/metrics.md describes them.

<a name="Client.events"></a>
#### Client.events()

```python
events(name: str, *, after: int = 0, timeout: float | None = None) -> Iterator[Event]
```

Returns the past events of a VM, followed by new ones as they occur.

It skips all events up to the `id` in `after`. After the timeout, in seconds, it raises
a `TimeoutError`. The timeout of the client applies only until the server responds.

If the server or a gateway closes the connection, the iterator connects again, and continues
after the last event. It ends when the VM is deleted or its process has ended. It raises an
exception after five failed attempts to connect within a few seconds, or at once if another
attempt cannot succeed.

A gateway on another host may close each connection, or refuse it, once the VM has no
process. If all five attempts fail and the last one fails in this way, the iterator ends
without an exception.

A server with too many event streams refuses another one with
[`ErrorCode.HOST_EXHAUSTED`](#ErrorCode.HOST_EXHAUSTED). The first request is then repeated up to four times within
two seconds. All its other errors are raised at once.

<a name="Client.wait"></a>
#### Client.wait()

```python
wait(name: str, *, timeout: float | None = None) -> Stop
```

Waits until a VM has stopped, and returns the reason.

<a name="Client.console"></a>
#### Client.console()

```python
console(name: str) -> socket.socket
```

Connects to the console of a VM.

The socket receives the output of the guest from now on, and sends input to the guest. The
connection ends when the VM stops.

<a name="Client.debugger"></a>
#### Client.debugger()

```python
debugger(name: str) -> socket.socket
```

Attaches a debugger to the kernel of a guest.

The socket carries the remote protocol of GDB, which
https://github.com/konradasb/kiln/blob/main/docs/debugging.md describes. The VM is paused
until the debugger continues it. After the end of the connection, the guest continues,
unless the VM was paused before. The timeout of the client applies only until this method
returns.

If the VM already has a debugger, this raises a [`ProblemError`](#ProblemError) with
[`ErrorCode.DEBUGGER_ATTACHED`](#ErrorCode.DEBUGGER_ATTACHED).

<a name="Client.connect_to_guest"></a>
#### Client.connect_to_guest()

```python
connect_to_guest(name: str, port: int, *, timeout: float | None = None) -> socket.socket
```

Connects to a vsock port of a guest, like [`connect_to_guest`](#connect_to_guest).

The VM can be on another host, because the connection uses the API instead of the vsock
socket. For a remote VM, a shutdown of the writing half of the socket closes the
connection.

<a name="Client.agent"></a>
#### Client.agent()

```python
agent(name: str, *, patience: float = 10) -> Agent
```

Returns a client of the agent in a guest, which can be on another host.

This does not connect yet.

Parameters:

- `name`: The name of the VM.
- `patience`: The time limit in seconds for the agent to start, for example in a guest that is still booting.

<a name="Client.snapshot"></a>
#### Client.snapshot()

```python
snapshot(
    name: str,
    directory: StrPath,
    *,
    changes_since: str | None = None,
    with_disks: bool = False,
) -> Snapshot
```

Saves a VM to a new directory. [`Client.restore`](#Client.restore) restores it in another process.

The guest runs while its memory and disks are copied, except for a short pause, and the
snapshot contains the state at that pause. This method returns when the snapshot is on disk.

This program creates the files and passes them to the process of the VM, which can therefore
belong to another user or have no access to files. The files are removed after an error. A
snapshot contains all secrets of the guest, so only this user can read it.

An exception in this thread, such as `KeyboardInterrupt` after Ctrl-C, cancels the
snapshot. No files remain, and a VM that was paused for the snapshot resumes at once.

The directory is always on the host of this program, even if the VM is on another host. A
remote VM is paused until all data has arrived.

Parameters:

- `name`: The name of the VM.
- `directory`: The path of the snapshot, which must not exist.
- `changes_since`: The ID of the parent of an incremental snapshot, which contains only the changes since then. It must be the last snapshot of the VM, or the one that the VM was restored from if there is no later one. An incremental snapshot has a shorter pause. It requires `memory.track_changes`.
- `with_disks`: Whether to include the guest's writes to all disks with an overlay. The snapshot can then be restored while the original VM continues to run. By default, it contains only disks with a temporary overlay, which would otherwise be lost.

<a name="Client.stream_snapshot"></a>
#### Client.stream_snapshot()

```python
stream_snapshot(
    name: str,
    output: int | SupportsFileno,
    *,
    changes_since: str | None = None,
    with_disks: bool = False,
) -> Snapshot
```

Writes a snapshot of a VM to a pipe, a stream socket or a regular file.

The VM is paused until the output has accepted all of the snapshot, and then resumes if it
was running. The process of the VM writes to the output directly. The reader can store the
stream with `kiln snapshot receive`, or restore it by a path such as `/dev/fd/5` with
[`Client.restore`](#Client.restore). If this fails, the stream is incomplete, and both refuse it. A success does
not mean that the reader has stored the snapshot. If the VM is on another host, this program
writes to the output.

Parameters:

- `name`: The name of the VM.
- `output`: The open file, or its descriptor. The caller closes it. A reader sees the end of a pipe only after that.
- `changes_since`: The ID of the parent, as for [`Client.snapshot`](#Client.snapshot).
- `with_disks`: Whether the snapshot includes all disks with an overlay, as for [`Client.snapshot`](#Client.snapshot).

<a name="Client.create_dump"></a>
#### Client.create_dump()

```python
create_dump(name: str, path: StrPath) -> Dump
```

Writes a crash dump of a VM to a new file.

The dump is an ELF core file with the memory of the guest and the registers of its vCPUs.
Debuggers such as `crash` and `drgn` can read it. The guest continues to run while its
memory is copied, except for a short pause.

The file is always on the host of this program. A VM on another host is paused until all
data has arrived. No file remains after an error. The dump contains all secrets in the
memory of the guest, so only this user can read it.

Parameters:

- `name`: The name of the VM.
- `path`: The path of the dump, which must not exist.

<a name="Client.record_working_set"></a>
#### Client.record_working_set()

```python
record_working_set(name: str, directory: StrPath) -> WorkingSet
```

Records the memory that a VM has accessed since it was restored from a snapshot.

It adds this working set to the snapshot in the directory, which reduces the startup time of
later restores. The VM continues to run. One recording is sufficient. Use a VM that was
restored and has just performed the typical first operations of later VMs.

<a name="Client.fork"></a>
#### Client.fork()

```python
fork(
    name: str,
    children: Sequence[Child],
    *,
    overlays: Mapping[str, Overlay] | None = None,
    paused: bool = False,
) -> Forks
```

Creates clones of a VM, each in its own process, from its current memory and disks.

The VM is paused for some milliseconds. Its spec requires `lifecycle.forkable`, and an
overlay for each writable disk:

```python
forks = client.fork("web", [
    kiln.Child("web-1", "/run/web-1.sock", vsock="/run/web-1.vsock"),
    kiln.Child("web-2", "/run/web-2.sock", vsock="/run/web-2.vsock"),
])
```

After an error or a timeout, all children are killed and their files are removed. If the
host cannot create some of the children, the others exist, and [`ForkedChild.error`](#ForkedChild.error)
contains the reason.

A request can contain 253 open files, which is enough for 60 children with two sockets and
one overlay each. For more children, pause the VM and fork it several times.

If the parent has an `automatic` or `user` network, specify another one for each child.
[`create_networks`](#create_networks) creates them.

Parameters:

- `name`: The name of the VM.
- `children`: The children to create.
- `overlays`: The new overlays of the parent, by disk ID. The previous overlay becomes a layer that the parent and all children read. The default for a missing disk is the same as in [`Child.disks`](#Child.disks).
- `paused`: Whether the children stay paused until [`Client.resume`](#Client.resume) is called.

<a name="Client.migrate"></a>
#### Client.migrate()

```python
migrate(
    name: str,
    destination: Client,
    *,
    overrides: SpecOverrides | None = None,
    max_pause: float | None = None,
    copy_overlays: Sequence[str] = (),
) -> Vm
```

Migrates a VM to the process of another client, and returns the stopped VM.

The guest runs while its memory is copied, except for a short pause at the end. On success,
the VM runs at the destination, and this process has a stopped VM with the reason
[`StopReason.MIGRATED`](#StopReason.MIGRATED):

```python
destination = kiln.Client.remote("10.0.0.3:7443", credentials)
source.migrate("web", destination)
source.delete("web")
```

The destination can be on another host, but the VM must be on this one. All disks must be on
storage that both hosts share, except the contents of each `temporary_overlay` and of the
overlays in `copy_overlays`, which are copied. For a destination on another host, all data
passes through this program, which must exist until the end.

A timeout cancels the migration. If it is too late for that, this method waits for the
outcome for up to 15 seconds, and returns it. Without a response, it raises a
[`ProblemError`](#ProblemError) with the code [`ErrorCode.MIGRATION_OUTCOME_UNKNOWN`](#ErrorCode.MIGRATION_OUTCOME_UNKNOWN), whose cause
is the `TimeoutError`.

After an error, the guest continues to run at the source, except after this code or a
[`ConnectionLostError`](#ConnectionLostError). The guest may then run at the destination.

Parameters:

- `name`: The name of the VM.
- `destination`: The client of a process that has no VM yet.
- `overrides`: The settings that differ at the destination, such as the paths of sockets.
- `max_pause`: The maximum pause in seconds for the memory and the copied overlays that remain at the end. If Kiln expects a longer pause, the migration fails. The default is 0.3.
- `copy_overlays`: The IDs of the disks whose persistent `overlay` is copied. The destination creates the files, which must not exist there, and needs only the image and the layers of each disk. The files at the source remain, and are outdated. Both hosts need a later version than Kiln 1.0.

<a name="Client.add_disk"></a>
#### Client.add_disk()

```python
add_disk(name: str, disk: DiskSpec) -> Vm
```

Adds a disk to a running VM, and returns the VM.

The guest detects the disk without a rescan. The spec of the VM requires
`lifecycle.hotplug`:

```python
client.add_disk("web", kiln.DiskSpec(id="data", path="/images/data.img"))
```

This method opens the image, and creates the overlay if it does not exist. If the disk has a
disk server, this method connects to it, and waits for its answer. A disk without an ID gets
the first free one, such as `disk1`.

<a name="Client.use_merged_layer"></a>
#### Client.use_merged_layer()

```python
use_merged_layer(name: str, disk: str, count: int, merged: StrPath) -> Vm
```

Replaces the lowest layers of a disk with one merged layer, and returns the VM.

The content of the disk stays the same. The spec of the VM requires
`lifecycle.forkable`, and the guest is paused during the replacement. The command
`kiln disk merge` creates the file from the lowest layers in the spec, also while the VM
is running. The file can also contain the layers of [`Client.merge_unlisted_layers`](#Client.merge_unlisted_layers).

Parameters:

- `name`: The name of the VM.
- `disk`: The ID of the disk.
- `count`: The number of layers in the file.
- `merged`: The path of the merged layer.

<a name="Client.merge_unlisted_layers"></a>
#### Client.merge_unlisted_layers()

```python
merge_unlisted_layers(name: str, disk: str, merged: StrPath) -> LayerCounts
```

Merges the layers of a disk that its spec does not contain into a new file.

They are former temporary overlays, which have no path, or come from a snapshot below a
temporary overlay. The spec of the VM requires `lifecycle.forkable`. The guest is paused
briefly at the start, and runs during the merge.

If the spec contains no layers, [`Client.use_merged_layer`](#Client.use_merged_layer) can replace the layers with this
file. Otherwise, merge the file with the layers in the spec first. The command
`kiln disk merge --vm` performs all steps.

Only this user can read the file. No file remains after an error, or if the disk has no such
layers.

Parameters:

- `name`: The name of the VM.
- `disk`: The ID of the disk.
- `merged`: The path of the merged layer, which must not exist.

<a name="Client.add_network"></a>
#### Client.add_network()

```python
add_network(name: str, network: NetworkSpec, backend: ChildNetwork | None = None) -> Vm
```

Adds a network card to a running VM, and returns the VM.

The guest detects the card without a rescan, but has to configure its address itself. The
spec of the VM requires `lifecycle.hotplug`.

Parameters:

- `name`: The name of the VM.
- `network`: The network card. Without an ID, it gets the first free one, such as `net1`.
- `backend`: The device, as for a child of a fork. The default is the `tap` of the network card, which this method opens. [`create_networks`](#create_networks) creates a network for a card with another backend.

<a name="Client.add_share"></a>
#### Client.add_share()

```python
add_share(name: str, share: ShareSpec) -> Vm
```

Adds a shared directory to a running VM, and returns the VM.

The guest detects the device without a rescan, and has to mount the directory by its tag.
The spec of the VM requires `lifecycle.hotplug`. A share without a tag gets the first free
one, such as `share0`.

<a name="Client.add_vhost_user"></a>
#### Client.add_vhost_user()

```python
add_vhost_user(name: str, device: VhostUserSpec) -> Vm
```

Adds a device that another process implements to a running VM, and returns the VM.

The guest detects the device without a rescan. The back end must already listen at the
socket. The spec of the VM requires `lifecycle.hotplug` and `memory.shared`. A device
without an ID gets the first free one, such as `vhost0`.

<a name="Client.add_pmem"></a>
#### Client.add_pmem()

```python
add_pmem(name: str, device: PmemSpec) -> Vm
```

Adds a pmem device to a running VM, and returns the VM.

The guest detects the device without a rescan, and has to mount its file system itself. The
spec of the VM requires `lifecycle.hotplug`. A device without an ID gets the first free
one, such as `pmem0`.

<a name="Client.add_host_device"></a>
#### Client.add_host_device()

```python
add_host_device(name: str, device: HostDeviceSpec) -> Vm
```

Adds a PCI device of the host to a running VM, and returns the VM.

The guest detects the device without a rescan. The device must be bound to `vfio-pci`, and
the spec of the VM requires `lifecycle.hotplug`. A device without an ID gets the first
free one, such as `host0`.

The first such device pins the whole memory of the guest, so the call takes longer for a
larger VM.

<a name="Client.remove_disk"></a>
#### Client.remove_disk()

```python
remove_disk(name: str, disk: str, *, timeout: float | None = 10) -> None
```

Requests the guest to release the disk with this ID, and waits until it has done so.

Unmount the file systems of the disk in the guest first. A guest that is still booting may
miss the request. After the timeout, in seconds, this raises a `TimeoutError`. The
request stays in effect, and another call notifies the guest again.

If the host could not write the last writes of the guest to the overlay of the disk, this
raises a [`ProblemError`](#ProblemError) with the code `ErrorCode.HOST_EXHAUSTED`. The guest has
released the disk in this case.

<a name="Client.remove_network"></a>
#### Client.remove_network()

```python
remove_network(name: str, network: str, *, timeout: float | None = 10) -> None
```

Requests the guest to release a network card, and waits like [`Client.remove_disk`](#Client.remove_disk).

<a name="Client.remove_share"></a>
#### Client.remove_share()

```python
remove_share(name: str, tag: str, *, timeout: float | None = 10) -> None
```

Requests the guest to release a shared directory.

This waits like [`Client.remove_disk`](#Client.remove_disk). Unmount the directory in the guest first. The files on
the host remain.

<a name="Client.remove_vhost_user"></a>
#### Client.remove_vhost_user()

```python
remove_vhost_user(name: str, device: str, *, timeout: float | None = 10) -> None
```

Requests the guest to release a vhost-user device.

This waits like [`Client.remove_disk`](#Client.remove_disk). Kiln closes the connection to the back end after the
removal.

<a name="Client.remove_pmem"></a>
#### Client.remove_pmem()

```python
remove_pmem(name: str, device: str, *, timeout: float | None = 10) -> None
```

Requests the guest to release a pmem device.

This waits like [`Client.remove_disk`](#Client.remove_disk). Unmount the file system in the guest first. The image
on the host remains.

<a name="Client.remove_host_device"></a>
#### Client.remove_host_device()

```python
remove_host_device(name: str, device: str, *, timeout: float | None = 10) -> None
```

Requests the guest to release a PCI device of the host.

This waits like [`Client.remove_disk`](#Client.remove_disk). The host can use the device again afterwards.

<a name="Command"></a>
### class Command

```python
Command(
    connection: Connection,
    request: dict[str, Any],
    stdin: Source | None,
    stdout: Sink | None,
    stderr: Sink | None,
    max_output: int | None,
)
```

A command that [`Agent.start`](#Agent.start) has started.

A `with` statement kills the command at its end if it is still running.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="Command.returncode"></a>`returncode` | `int \| None` | The exit code, or the negative number in Linux of the signal that killed the command. It is None while the command is running. |

<a name="Command.close"></a>
#### Command.close()

```python
close() -> None
```

Kills the command and all of its processes if it is still running.

This method waits up to 5 seconds for a write to `stdout` or `stderr`. A write that is
still blocked then may continue to use the file. A write can also call this method itself.

<a name="Command.wait"></a>
#### Command.wait()

```python
wait(timeout: float | None = None) -> int
```

Waits until the command has ended and all of its output is written.

Returns the exit code, or the negative number of the signal that killed the command. After
the timeout, in seconds, it raises a `TimeoutError`, and the command continues to
run.

If a read of the input failed, the input of the command ended there. If the command was
successful nevertheless, this raises the error of the read.

<a name="Command.send_signal"></a>
#### Command.send_signal()

```python
send_signal(signal: int) -> None
```

Sends a signal to the command. It has no effect after the end.

The signal is a member of `signal.Signals` or a number in Linux, which can differ from the
one on this host. A `ValueError` is raised for 0, for real-time signals, and for
signals that Linux does not have.

While the command does not read its input, the signal waits behind this input.

<a name="Command.resize"></a>
#### Command.resize()

```python
resize(size: TerminalSize) -> None
```

Changes the size of the terminal.

<a name="ConnectionLostError"></a>
### class ConnectionLostError

```python
class ConnectionLostError(KilnError, ConnectionError)
```

The connection ended before the response arrived. The operation may have taken place.

<a name="CopyTooLargeError"></a>
### class CopyTooLargeError

```python
class CopyTooLargeError(AgentError)
```

The guest has sent more than the maximum size of a copy.

<a name="CpuArchitecture"></a>
### class CpuArchitecture

```python
class CpuArchitecture(Word)
```

A processor architecture.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="CpuArchitecture.X86_64"></a>`X86_64` | `'x86-64'` | The 64-bit architecture of Intel and AMD. |
| <a name="CpuArchitecture.AARCH64"></a>`AARCH64` | `'aarch64'` | The 64-bit architecture of Arm. |

<a name="CpuLevel"></a>
### class CpuLevel

```python
class CpuLevel(Word)
```

A microarchitecture level of x86-64.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="CpuLevel.X86_64_V2"></a>`X86_64_V2` | `'x86-64-v2'` | SSE4.2 and POPCNT: processors since about 2009. |
| <a name="CpuLevel.X86_64_V3"></a>`X86_64_V3` | `'x86-64-v3'` | AVX2, BMI and FMA: Intel since Haswell, AMD since Zen. |
| <a name="CpuLevel.X86_64_V4"></a>`X86_64_V4` | `'x86-64-v4'` | AVX-512: Intel servers since Skylake, AMD since Zen 4. |

<a name="CpuProfile"></a>
### class CpuProfile

```python
CpuProfile(
    *,
    address_bits: int | None = None,
    architecture: CpuArchitecture | None = None,
    features: list[str] = list(),
    level: CpuLevel | None = None,
    midr: str | None = None,
    signature: CpuSignature | None = None,
    vendor: CpuVendor | None = None,
    without: list[str] = list(),
)
```

The CPU that the guest sees, so that the guest can move between hosts with different
processors.

With `level` or `features`, the guest gets exactly these features. Without either, it gets
the features of the host.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="CpuProfile.address_bits"></a>`address_bits` | `int \| None` | The width of physical addresses in bits. The default is that of the host. |
| <a name="CpuProfile.architecture"></a>`architecture` | `CpuArchitecture \| None` | The architecture of the hosts. The default is x86-64. |
| <a name="CpuProfile.features"></a>`features` | `list[str]` | Additional features, by their names in Linux, such as `aes`. The host must support all of them. |
| <a name="CpuProfile.level"></a>`level` | `CpuLevel \| None` | The microarchitecture level of x86-64, together with the mitigations that the host offers. |
| <a name="CpuProfile.midr"></a>`midr` | `str \| None` | The required model of the host's processor, for aarch64: the value of `MIDR_EL1` in hexadecimal notation, such as `0x413fd0c1`. The default is any model. |
| <a name="CpuProfile.signature"></a>`signature` | `CpuSignature \| None` | The processor model that the guest sees, for x86-64. The default is that of the host. Kernels choose mitigations by the model. |
| <a name="CpuProfile.vendor"></a>`vendor` | `CpuVendor \| None` | The required vendor of the host's processor, for x86-64. The default is any vendor. |
| <a name="CpuProfile.without"></a>`without` | `list[str]` | Features to hide from the guest, together with all features that depend on them. |

<a name="CpuSignature"></a>
### class CpuSignature

```python
CpuSignature(*, family: int, model: int, stepping: int)
```

A processor model, in the numbers that `lscpu` shows.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="CpuSignature.family"></a>`family` | `int` | The family. |
| <a name="CpuSignature.model"></a>`model` | `int` | The model within the family. |
| <a name="CpuSignature.stepping"></a>`stepping` | `int` | The revision of the model. |

<a name="CpuSpec"></a>
### class CpuSpec

```python
CpuSpec(
    *,
    count: int = 1,
    hyper_v: bool = False,
    max: int | None = None,
    nested_virtualization: bool = False,
    performance_counters: bool = False,
    profile: CpuProfile | None = None,
)
```

The vCPUs of a VM.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="CpuSpec.count"></a>`count` | `int` | The number of vCPUs. With a `max`, the number can be changed while the VM runs. |
| <a name="CpuSpec.hyper_v"></a>`hyper_v` | `bool` | Whether the guest has the Hyper-V interface of KVM. Windows requires it for an efficient clock, and for not failing when the VM was paused. Linux guests do not need it. Only for x86-64. |
| <a name="CpuSpec.max"></a>`max` | `int \| None` | The maximum number of vCPUs while the VM runs. By default, the number is fixed. Each possible vCPU needs a thread and some memory of the host, even if the guest cannot use it. |
| <a name="CpuSpec.nested_virtualization"></a>`nested_virtualization` | `bool` | Whether the guest can run VMs itself. This exposes more of the host's kernel to the guest. Only for x86-64. |
| <a name="CpuSpec.performance_counters"></a>`performance_counters` | `bool` | Whether the guest can use hardware performance counters. They make some boots slower. |
| <a name="CpuSpec.profile"></a>`profile` | `CpuProfile \| None` | The CPU features of the guest, for guests that move between hosts with different processors. The default is all features of the host. |

<a name="CpuUpdate"></a>
### class CpuUpdate

```python
CpuUpdate(*, count: int | None = None)
```

Changes to the vCPUs of a VM.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="CpuUpdate.count"></a>`count` | `int \| None` | The new number of vCPUs, from 1 up to `max` in the spec. The guest can use additional vCPUs at once, and releases vCPUs asynchronously. |

<a name="CpuVendor"></a>
### class CpuVendor

```python
class CpuVendor(Word)
```

A processor vendor.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="CpuVendor.INTEL"></a>`INTEL` | `'intel'` | Intel, and vendors whose processors use the same feature flags. |
| <a name="CpuVendor.AMD"></a>`AMD` | `'amd'` | AMD, and Hygon, whose processors are based on AMD's. |

<a name="Credentials"></a>
### class Credentials

```python
Credentials(
    *,
    certificate: str | os.PathLike[str],
    key: str | os.PathLike[str],
    host_authority: str | os.PathLike[str],
)
```

The PEM files of a client on another host.

https://github.com/konradasb/kiln/blob/main/docs/remote-access.md describes how to create them.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="Credentials.certificate"></a>`certificate` | `str \| os.PathLike[str]` | The certificate chain of the client, starting with its own certificate. |
| <a name="Credentials.key"></a>`key` | `str \| os.PathLike[str]` | The private key of the client's certificate. |
| <a name="Credentials.host_authority"></a>`host_authority` | `str \| os.PathLike[str]` | The certificates of the authorities that sign host certificates. The client trusts no other authority, not even those of the operating system. |

<a name="DeadlineAction"></a>
### class DeadlineAction

```python
class DeadlineAction(Word)
```

What happens to a VM whose deadline passes.

In both cases, the VM cannot run again until a client extends or removes the deadline.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="DeadlineAction.PAUSE"></a>`PAUSE` | `'pause'` | The VM is paused. |
| <a name="DeadlineAction.STOP"></a>`STOP` | `'stop'` | The VM is killed. |

<a name="DeadlineSpec"></a>
### class DeadlineSpec

```python
DeadlineSpec(*, action: DeadlineAction | None = None, after_ms: int | None = None)
```

A deadline that a client must extend before it passes.

A deadline without any field has no effect, and removes an existing one.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="DeadlineSpec.action"></a>`action` | `DeadlineAction \| None` | What happens when the deadline passes. |
| <a name="DeadlineSpec.after_ms"></a>`after_ms` | `int \| None` | The time until the deadline, in milliseconds. It counts from the creation of the VM in its process, or from the last change of the deadline, and includes the time during which the host is suspended. |

<a name="DiskFormat"></a>
### class DiskFormat

```python
class DiskFormat(Word)
```

The image format of a disk.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="DiskFormat.RAW"></a>`RAW` | `'raw'` | The content of the disk, byte for byte. |
| <a name="DiskFormat.QCOW2"></a>`QCOW2` | `'qcow2'` | The format of QEMU, in version 2 or 3. |
| <a name="DiskFormat.VHD"></a>`VHD` | `'vhd'` | The format of Virtual PC, older versions of Hyper-V, and Azure. |
| <a name="DiskFormat.VHDX"></a>`VHDX` | `'vhdx'` | The format of Hyper-V. |
| <a name="DiskFormat.VMDK"></a>`VMDK` | `'vmdk'` | The format of `VMware`. |

<a name="DiskOverrides"></a>
### class DiskOverrides

```python
DiskOverrides(
    *,
    direct_io: bool | None = None,
    layer_server: LayerServerSpec | None = None,
    layers: list[str] | None = None,
    overlay: str | None = None,
    path: str | None = None,
    rate_limit: RateLimitSpec | None = None,
    rate_limit_group: str | None = None,
    referenced_files: list[str] | None = None,
    temporary_overlay: str | None = None,
)
```

The changed host side of a disk.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="DiskOverrides.direct_io"></a>`direct_io` | `bool \| None` | Whether the disk bypasses the page cache of the host. The files of a snapshot on a tmpfs require `false`. |
| <a name="DiskOverrides.layer_server"></a>`layer_server` | `LayerServerSpec \| None` | The disk server for layers, in place of the previous one. The layers from the previous server keep the names of their images, unless `layers` replaces them. |
| <a name="DiskOverrides.layers"></a>`layers` | `list[str] \| None` | All layers below the overlay that are not part of a snapshot. They replace a saved layer that was passed as an open file, such as `/dev/fd/N/NAME`. |
| <a name="DiskOverrides.overlay"></a>`overlay` | `str \| None` | The path of the overlay. If the snapshot contains the disk, this is a new overlay. Otherwise, the file must be the overlay of the saved VM, or a copy, with the contents from the time of the snapshot. |
| <a name="DiskOverrides.path"></a>`path` | `str \| None` | The path of the image or block device, or of the socket of the disk server. The size and the contents of the disk must be the same as at the time of the snapshot. |
| <a name="DiskOverrides.rate_limit"></a>`rate_limit` | `RateLimitSpec \| None` | The rate limit of the disk. An empty limit removes it. |
| <a name="DiskOverrides.rate_limit_group"></a>`rate_limit_group` | `str \| None` | The name of the entry of `rate_limits` that the disk shares with other devices. |
| <a name="DiskOverrides.referenced_files"></a>`referenced_files` | `list[str] \| None` | All further files of an image that is not `raw`, such as backing files. |
| <a name="DiskOverrides.temporary_overlay"></a>`temporary_overlay` | `str \| None` | The directory for a new temporary overlay. The snapshot must contain the disk. |

<a name="DiskServerSpec"></a>
### class DiskServerSpec

```python
DiskServerSpec(
    *,
    image: str,
    on_timeout: OnDiskTimeout = OnDiskTimeout.FAIL,
    timeout_ms: int | None = None,
)
```

An image that a disk server fetches on demand.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="DiskServerSpec.image"></a>`image` | `str` | The name of the image. Only the server interprets it. |
| <a name="DiskServerSpec.on_timeout"></a>`on_timeout` | `OnDiskTimeout` | The action if a read exceeds the timeout. |
| <a name="DiskServerSpec.timeout_ms"></a>`timeout_ms` | `int \| None` | How long a read of the guest waits for the server, in milliseconds. The same limit applies to the first connection to the server. The default is 60000. |

<a name="DiskSpec"></a>
### class DiskSpec

```python
DiskSpec(
    *,
    direct_io: bool | None = None,
    format: DiskFormat = DiskFormat.RAW,
    id: str | None = None,
    layer_server: LayerServerSpec | None = None,
    layers: list[str] = list(),
    overlay: str | None = None,
    path: str,
    queues: int | None = None,
    rate_limit: RateLimitSpec | None = None,
    rate_limit_group: str | None = None,
    read_only: bool = False,
    referenced_files: list[str] = list(),
    server: DiskServerSpec | None = None,
    size: str | None = None,
    temporary_overlay: str | None = None,
)
```

A disk.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="DiskSpec.direct_io"></a>`direct_io` | `bool \| None` | Whether the disk bypasses the page cache of the host, for its image, its overlay and its layers. The memory use of the host is then predictable, but repeated reads reach the storage. The file systems must support direct I/O, which a tmpfs does not. Not available with a disk server. The size of an image that the guest writes to must be a multiple of the block size of the storage, at most 4096 bytes. |
| <a name="DiskSpec.format"></a>`format` | `DiskFormat` | The image format. Kiln never guesses the format from the contents. The guest cannot write to an image that is not `raw`, so the disk requires an overlay or `read_only`. |
| <a name="DiskSpec.id"></a>`id` | `str \| None` | The ID of the disk. The default is `disk0` for the first disk. |
| <a name="DiskSpec.layer_server"></a>`layer_server` | `LayerServerSpec \| None` | The disk server for the layers whose path begins with that of its socket. It provides the file of each layer on demand while the guest runs. |
| <a name="DiskSpec.layers"></a>`layers` | `list[str]` | Read-only overlays between the disk and `overlay`, the lowest first, which were frozen when the VM was forked. Any number of VMs can share them. Layers from temporary overlays have no path and are not listed. `/dev/fd/N/NAME` is a file in an open directory that the client sends with the request. With `layer_server`, `SOCKET/IMAGE` is an image of this server. |
| <a name="DiskSpec.overlay"></a>`overlay` | `str \| None` | The path of a file that receives all writes of the guest, while the disk remains unmodified. VMs with separate overlays can share a disk. A missing or empty file is a new overlay. |
| <a name="DiskSpec.path"></a>`path` | `str` | The path of the image or block device. With `server`, the path of the Unix socket of the disk server. |
| <a name="DiskSpec.queues"></a>`queues` | `int \| None` | The number of queues for requests. With several queues, the vCPUs of the guest send requests in parallel, and the threads of `io.workers` serve them. Linux uses at most one for each vCPU. All queues share the rate limits. |
| <a name="DiskSpec.rate_limit"></a>`rate_limit` | `RateLimitSpec \| None` | The rate limit of the disk. A flush counts as one operation without bytes. |
| <a name="DiskSpec.rate_limit_group"></a>`rate_limit_group` | `str \| None` | The name of the entry of `rate_limits` that the disk shares with other devices. That limit applies in addition to `rate_limit`. |
| <a name="DiskSpec.read_only"></a>`read_only` | `bool` | Whether the disk is read-only for the guest. |
| <a name="DiskSpec.referenced_files"></a>`referenced_files` | `list[str]` | All further files of an image that is not `raw`, such as the backing files of a `qcow2` image. Kiln opens no file that only the image names. A name in the image selects the file in this list with the same file name, in any directory. |
| <a name="DiskSpec.server"></a>`server` | `DiskServerSpec \| None` | The settings of a disk server, a program that fetches the image on demand while the guest runs. The guest cannot write to the image, so the disk requires an overlay or `read_only`. |
| <a name="DiskSpec.size"></a>`size` | `str \| None` | The minimum size of a disk with an overlay, which can be larger than its image. The part beyond the end of the image initially contains zeros. The default is the size of the image. If the overlay already has a larger disk, for example after a resize, that size applies. |
| <a name="DiskSpec.temporary_overlay"></a>`temporary_overlay` | `str \| None` | The directory for an unnamed overlay that is discarded with the VM, in place of `overlay`. Flushes are free, because the data does not outlive the VM. |

<a name="DiskUpdate"></a>
### class DiskUpdate

```python
DiskUpdate(*, rate_limit: RateLimitSpec | None = None, size: str | None = None)
```

Changes to a disk.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="DiskUpdate.rate_limit"></a>`rate_limit` | `RateLimitSpec \| None` | The new rate limit. An empty limit removes it. |
| <a name="DiskUpdate.size"></a>`size` | `str \| None` | The new size, a multiple of 512 bytes. A disk with an overlay can only grow. Without an overlay, a smaller file is grown, if the guest can write to it. Any other file or block device must already have this size. |

<a name="Dump"></a>
### class Dump

```python
Dump(*, kernel: str | None = None)
```

A completed crash dump.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="Dump.kernel"></a>`kernel` | `str \| None` | The release of the guest's Linux kernel, such as `6.12.63`. Without this, the memory has no description of a Linux kernel (`VMCOREINFO`), and debuggers may not recognise the dump. |

<a name="ErrorCode"></a>
### class ErrorCode

```python
class ErrorCode(Word)
```

The codes of what can go wrong. A code never changes its meaning.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="ErrorCode.KVM_NOT_ALLOWED"></a>`KVM_NOT_ALLOWED` | `'KILN-E0101'` | The user may not open `/dev/kvm`. |
| <a name="ErrorCode.NO_KVM"></a>`NO_KVM` | `'KILN-E0102'` | `/dev/kvm` does not exist. |
| <a name="ErrorCode.KVM_TOO_OLD"></a>`KVM_TOO_OLD` | `'KILN-E0103'` | KVM lacks a capability. |
| <a name="ErrorCode.HOST_EXHAUSTED"></a>`HOST_EXHAUSTED` | `'KILN-E0104'` | The host has reached a limit for memory, threads or open files. |
| <a name="ErrorCode.NO_IO_URING"></a>`NO_IO_URING` | `'KILN-E0105'` | The kernel refused to set up `io_uring` for a disk. |
| <a name="ErrorCode.API_SOCKET_NOT_MADE"></a>`API_SOCKET_NOT_MADE` | `'KILN-E0106'` | The API socket cannot be created. |
| <a name="ErrorCode.RUNTIME_DIRECTORY_NOT_USABLE"></a>`RUNTIME_DIRECTORY_NOT_USABLE` | `'KILN-E0107'` | The runtime directory of the user cannot be used. |
| <a name="ErrorCode.PROCESS_NOT_STARTED"></a>`PROCESS_NOT_STARTED` | `'KILN-E0108'` | The process of a background VM did not start. |
| <a name="ErrorCode.HOST_PAGE_SIZE"></a>`HOST_PAGE_SIZE` | `'KILN-E0109'` | The kernel of the host has pages of another size than 4 KiB. |
| <a name="ErrorCode.UNKNOWN_FIELD"></a>`UNKNOWN_FIELD` | `'KILN-E0201'` | The spec has an unknown field. |
| <a name="ErrorCode.GUEST_MEMORY_TOO_SMALL"></a>`GUEST_MEMORY_TOO_SMALL` | `'KILN-E0202'` | The kernel or the initramfs does not fit in guest memory. |
| <a name="ErrorCode.INVALID_KERNEL_ARGUMENTS"></a>`INVALID_KERNEL_ARGUMENTS` | `'KILN-E0203'` | The kernel arguments are too long, or contain a null byte. |
| <a name="ErrorCode.INVALID_SPEC_SYNTAX"></a>`INVALID_SPEC_SYNTAX` | `'KILN-E0204'` | The spec is not valid TOML or JSON. |
| <a name="ErrorCode.INVALID_VALUE"></a>`INVALID_VALUE` | `'KILN-E0205'` | A spec field has an invalid value. |
| <a name="ErrorCode.MISSING_FIELD"></a>`MISSING_FIELD` | `'KILN-E0206'` | A required spec field is missing. |
| <a name="ErrorCode.SPEC_NOT_READ"></a>`SPEC_NOT_READ` | `'KILN-E0207'` | The spec file cannot be read. |
| <a name="ErrorCode.STATE_NOT_ALLOWED"></a>`STATE_NOT_ALLOWED` | `'KILN-E0301'` | The operation is not possible in the current state of the VM. |
| <a name="ErrorCode.VM_NOT_FOUND"></a>`VM_NOT_FOUND` | `'KILN-E0302'` | No VM has this name. |
| <a name="ErrorCode.VM_EXISTS"></a>`VM_EXISTS` | `'KILN-E0303'` | The process already has another VM. |
| <a name="ErrorCode.AMBIGUOUS_NAME"></a>`AMBIGUOUS_NAME` | `'KILN-E0304'` | A name prefix matches several VMs. |
| <a name="ErrorCode.NAME_TAKEN"></a>`NAME_TAKEN` | `'KILN-E0305'` | A VM with this name already exists. |
| <a name="ErrorCode.PROCESS_GONE"></a>`PROCESS_GONE` | `'KILN-E0306'` | The process of a VM ended without removing the VM. |
| <a name="ErrorCode.PROCESS_NOT_ANSWERING"></a>`PROCESS_NOT_ANSWERING` | `'KILN-E0307'` | The process of a VM does not respond, or sends an invalid response. |
| <a name="ErrorCode.NO_CONSOLE"></a>`NO_CONSOLE` | `'KILN-E0308'` | The VM has no console. |
| <a name="ErrorCode.CONSOLE_FULL"></a>`CONSOLE_FULL` | `'KILN-E0309'` | The console has the maximum number of clients. |
| <a name="ErrorCode.NO_BALLOON"></a>`NO_BALLOON` | `'KILN-E0310'` | The VM has no balloon. |
| <a name="ErrorCode.NO_VSOCK"></a>`NO_VSOCK` | `'KILN-E0311'` | The VM has no vsock device. |
| <a name="ErrorCode.NOT_HOTPLUGGABLE"></a>`NOT_HOTPLUGGABLE` | `'KILN-E0312'` | The VM was not created for hotplug. |
| <a name="ErrorCode.DEVICE_NOT_FOUND"></a>`DEVICE_NOT_FOUND` | `'KILN-E0313'` | The VM has no device with this ID. |
| <a name="ErrorCode.DEVICE_EXISTS"></a>`DEVICE_EXISTS` | `'KILN-E0314'` | The VM has another device with this ID. |
| <a name="ErrorCode.DEBUGGER_ATTACHED"></a>`DEBUGGER_ATTACHED` | `'KILN-E0315'` | A debugger is attached to the VM. |
| <a name="ErrorCode.DEADLINE_PASSED"></a>`DEADLINE_PASSED` | `'KILN-E0316'` | The deadline of a VM has passed. |
| <a name="ErrorCode.DISK_NOT_OPENED"></a>`DISK_NOT_OPENED` | `'KILN-E0401'` | The file of a disk cannot be opened. |
| <a name="ErrorCode.NOT_A_DISK"></a>`NOT_A_DISK` | `'KILN-E0402'` | The path of a disk is neither a regular file nor a block device. |
| <a name="ErrorCode.DISK_IN_USE"></a>`DISK_IN_USE` | `'KILN-E0403'` | Another process uses a disk. |
| <a name="ErrorCode.NO_TAP"></a>`NO_TAP` | `'KILN-E0404'` | The tap device does not exist. |
| <a name="ErrorCode.TAP_IN_USE"></a>`TAP_IN_USE` | `'KILN-E0405'` | Another process uses a tap device. |
| <a name="ErrorCode.TAP_NOT_ALLOWED"></a>`TAP_NOT_ALLOWED` | `'KILN-E0406'` | The process lacks the permission to use a tap device. |
| <a name="ErrorCode.VSOCK_SOCKET_NOT_MADE"></a>`VSOCK_SOCKET_NOT_MADE` | `'KILN-E0407'` | The vsock socket cannot be created. |
| <a name="ErrorCode.KERNEL_NOT_READ"></a>`KERNEL_NOT_READ` | `'KILN-E0408'` | The kernel or the initramfs cannot be read. |
| <a name="ErrorCode.KERNEL_NOT_SUPPORTED"></a>`KERNEL_NOT_SUPPORTED` | `'KILN-E0409'` | The format of the kernel is not supported. |
| <a name="ErrorCode.CONSOLE_NOT_OPENED"></a>`CONSOLE_NOT_OPENED` | `'KILN-E0410'` | The console output file cannot be opened. |
| <a name="ErrorCode.NETWORK_NOT_MADE"></a>`NETWORK_NOT_MADE` | `'KILN-E0411'` | A network for the VM cannot be created. |
| <a name="ErrorCode.DISK_EMPTY"></a>`DISK_EMPTY` | `'KILN-E0412'` | A disk has no content. |
| <a name="ErrorCode.OVERLAY_NOT_USABLE"></a>`OVERLAY_NOT_USABLE` | `'KILN-E0413'` | The overlay of a disk is invalid, or belongs to another disk. |
| <a name="ErrorCode.DISK_SIZE_NOT_POSSIBLE"></a>`DISK_SIZE_NOT_POSSIBLE` | `'KILN-E0414'` | A disk of a running VM cannot be changed to the requested size. |
| <a name="ErrorCode.USER_NETWORK_NOT_MADE"></a>`USER_NETWORK_NOT_MADE` | `'KILN-E0415'` | A userspace network for the VM cannot be created. |
| <a name="ErrorCode.DESCRIPTOR_NOT_PASSED"></a>`DESCRIPTOR_NOT_PASSED` | `'KILN-E0416'` | The spec names a file descriptor that was not passed. |
| <a name="ErrorCode.CPU_PROFILE_NOT_MET"></a>`CPU_PROFILE_NOT_MET` | `'KILN-E0417'` | The host lacks a CPU feature of the CPU profile. |
| <a name="ErrorCode.SHARE_NOT_SERVED"></a>`SHARE_NOT_SERVED` | `'KILN-E0418'` | A host directory cannot be shared with the guest. |
| <a name="ErrorCode.NESTED_VIRTUALIZATION_NOT_OFFERED"></a>`NESTED_VIRTUALIZATION_NOT_OFFERED` | `'KILN-E0419'` | KVM on the host does not offer nested virtualization. |
| <a name="ErrorCode.VHOST_NOT_OFFERED"></a>`VHOST_NOT_OFFERED` | `'KILN-E0420'` | The host does not offer vhost-net to the VM. |
| <a name="ErrorCode.BACK_END_NOT_USABLE"></a>`BACK_END_NOT_USABLE` | `'KILN-E0421'` | The back end of a vhost-user device cannot be reached, or does not support the device. |
| <a name="ErrorCode.IMAGE_SIZE_NOT_SUPPORTED"></a>`IMAGE_SIZE_NOT_SUPPORTED` | `'KILN-E0422'` | The size of a writable image of a pmem device is not a multiple of 2 MiB. |
| <a name="ErrorCode.DISK_NOT_SERVED"></a>`DISK_NOT_SERVED` | `'KILN-E0423'` | The disk server does not provide the image of a disk. |
| <a name="ErrorCode.PANIC_DUMP_NOT_OPENED"></a>`PANIC_DUMP_NOT_OPENED` | `'KILN-E0424'` | The file for the crash dump after a panic cannot be used. |
| <a name="ErrorCode.IMAGE_NOT_USABLE"></a>`IMAGE_NOT_USABLE` | `'KILN-E0425'` | The image of a disk is invalid in its format, or needs an unsupported feature. |
| <a name="ErrorCode.HOST_DEVICE_NOT_FOUND"></a>`HOST_DEVICE_NOT_FOUND` | `'KILN-E0426'` | The host has no PCI device at an address. |
| <a name="ErrorCode.HOST_DEVICE_NOT_READY"></a>`HOST_DEVICE_NOT_READY` | `'KILN-E0427'` | The host still uses a PCI device, or has no IOMMU for it. |
| <a name="ErrorCode.HOST_DEVICE_NOT_USABLE"></a>`HOST_DEVICE_NOT_USABLE` | `'KILN-E0428'` | A PCI device of the host cannot be passed through. |
| <a name="ErrorCode.LOCKED_MEMORY_LIMIT"></a>`LOCKED_MEMORY_LIMIT` | `'KILN-E0429'` | The process may not lock the guest memory for PCI devices. |
| <a name="ErrorCode.ADDRESSES_TOO_SHORT"></a>`ADDRESSES_TOO_SHORT` | `'KILN-E0430'` | The guest memory exceeds the physical addresses of the guest. |
| <a name="ErrorCode.PANIC_SNAPSHOT_NOT_OPENED"></a>`PANIC_SNAPSHOT_NOT_OPENED` | `'KILN-E0431'` | The directory for the snapshot after a panic cannot be used. |
| <a name="ErrorCode.STATE_NOT_RESTORABLE"></a>`STATE_NOT_RESTORABLE` | `'KILN-E0501'` | A saved VM cannot be restored on this host, or at all. |
| <a name="ErrorCode.SNAPSHOT_IN_PROGRESS"></a>`SNAPSHOT_IN_PROGRESS` | `'KILN-E0502'` | A snapshot of the VM is being written. |
| <a name="ErrorCode.SNAPSHOT_NOT_WRITTEN"></a>`SNAPSHOT_NOT_WRITTEN` | `'KILN-E0503'` | A snapshot cannot be written to its files. |
| <a name="ErrorCode.SNAPSHOT_INTERRUPTED"></a>`SNAPSHOT_INTERRUPTED` | `'KILN-E0504'` | The VM ended while its snapshot was written. |
| <a name="ErrorCode.SNAPSHOT_NOT_READ"></a>`SNAPSHOT_NOT_READ` | `'KILN-E0505'` | A snapshot file cannot be read, or is not a snapshot file. |
| <a name="ErrorCode.SNAPSHOT_DAMAGED"></a>`SNAPSHOT_DAMAGED` | `'KILN-E0506'` | A snapshot is incomplete, or was modified. |
| <a name="ErrorCode.SNAPSHOT_FORMAT_NOT_SUPPORTED"></a>`SNAPSHOT_FORMAT_NOT_SUPPORTED` | `'KILN-E0507'` | This version of Kiln does not support the snapshot format. |
| <a name="ErrorCode.MEMORY_NOT_SERVED"></a>`MEMORY_NOT_SERVED` | `'KILN-E0508'` | The memory server of a VM did not provide its memory. |
| <a name="ErrorCode.CHANGES_UNKNOWN"></a>`CHANGES_UNKNOWN` | `'KILN-E0509'` | The changes since the parent of an incremental snapshot are unknown. |
| <a name="ErrorCode.SNAPSHOT_PARENT_MISSING"></a>`SNAPSHOT_PARENT_MISSING` | `'KILN-E0510'` | The parent of a snapshot is missing. |
| <a name="ErrorCode.NOT_FORKABLE"></a>`NOT_FORKABLE` | `'KILN-E0511'` | The VM was not created as forkable. |
| <a name="ErrorCode.DEVICE_NOT_FORKABLE"></a>`DEVICE_NOT_FORKABLE` | `'KILN-E0512'` | The VM has a device that its clones cannot share. |
| <a name="ErrorCode.DISK_NOT_SAVEABLE"></a>`DISK_NOT_SAVEABLE` | `'KILN-E0513'` | A disk cannot be included in a snapshot, or must be included. |
| <a name="ErrorCode.WORKING_SET_UNKNOWN"></a>`WORKING_SET_UNKNOWN` | `'KILN-E0514'` | The working set of a restored VM is unknown. |
| <a name="ErrorCode.STREAM_NOT_RESTORABLE"></a>`STREAM_NOT_RESTORABLE` | `'KILN-E0515'` | A VM cannot be restored directly from this snapshot stream. |
| <a name="ErrorCode.HIDDEN_BY_BACK_END"></a>`HIDDEN_BY_BACK_END` | `'KILN-E0516'` | An operation needs state or memory writes that only a vhost-user back end or a PCI device of the host knows. |
| <a name="ErrorCode.IMAGE_LOST"></a>`IMAGE_LOST` | `'KILN-E0517'` | The image of a pmem device can no longer be read. |
| <a name="ErrorCode.MIGRATION_INTERRUPTED"></a>`MIGRATION_INTERRUPTED` | `'KILN-E0518'` | The connection between the hosts of a migration ended early. |
| <a name="ErrorCode.MIGRATION_NOT_SUPPORTED"></a>`MIGRATION_NOT_SUPPORTED` | `'KILN-E0519'` | The other side of a migration does not support this kind of migration. |
| <a name="ErrorCode.MIGRATION_REFUSED"></a>`MIGRATION_REFUSED` | `'KILN-E0520'` | The destination of a migration cannot run the VM. |
| <a name="ErrorCode.MIGRATION_PAUSE_TOO_LONG"></a>`MIGRATION_PAUSE_TOO_LONG` | `'KILN-E0521'` | The guest writes too much memory for a migration with a short pause. |
| <a name="ErrorCode.MIGRATION_OUTCOME_UNKNOWN"></a>`MIGRATION_OUTCOME_UNKNOWN` | `'KILN-E0522'` | The connection ended during the handover of a VM, so the VM may run on the destination. |
| <a name="ErrorCode.MALFORMED_REQUEST"></a>`MALFORMED_REQUEST` | `'KILN-E0701'` | The request is not valid HTTP, or its content is malformed. |
| <a name="ErrorCode.NO_SUCH_PATH"></a>`NO_SUCH_PATH` | `'KILN-E0702'` | The API has no such path. |
| <a name="ErrorCode.METHOD_NOT_ALLOWED"></a>`METHOD_NOT_ALLOWED` | `'KILN-E0703'` | The path does not support the method. |
| <a name="ErrorCode.REQUEST_TOO_LARGE"></a>`REQUEST_TOO_LARGE` | `'KILN-E0704'` | The request is too large. |
| <a name="ErrorCode.UPGRADE_REQUIRED"></a>`UPGRADE_REQUIRED` | `'KILN-E0705'` | The path requires an HTTP upgrade. |
| <a name="ErrorCode.JAIL_NEEDS_ROOT"></a>`JAIL_NEEDS_ROOT` | `'KILN-E0801'` | Creating a jail requires root. |
| <a name="ErrorCode.JAIL_ROOT_NOT_USABLE"></a>`JAIL_ROOT_NOT_USABLE` | `'KILN-E0802'` | The directory cannot be used as a jail root. |
| <a name="ErrorCode.JAIL_CONTROL_GROUP_NOT_USABLE"></a>`JAIL_CONTROL_GROUP_NOT_USABLE` | `'KILN-E0803'` | The control group cannot be created, configured or joined. |
| <a name="ErrorCode.JAIL_NAMESPACE_NOT_ENTERED"></a>`JAIL_NAMESPACE_NOT_ENTERED` | `'KILN-E0804'` | The process cannot enter a namespace. |
| <a name="ErrorCode.JAIL_RIGHTS_NOT_DROPPED"></a>`JAIL_RIGHTS_NOT_DROPPED` | `'KILN-E0805'` | The process cannot drop its privileges. |
| <a name="ErrorCode.GUEST_STUCK"></a>`GUEST_STUCK` | `'KILN-E0901'` | A vCPU cannot continue. |
| <a name="ErrorCode.GUEST_SHUT_DOWN"></a>`GUEST_SHUT_DOWN` | `'KILN-E0902'` | A vCPU shut down after an unhandled fault (triple fault). |
| <a name="ErrorCode.DEVICE_STUCK"></a>`DEVICE_STUCK` | `'KILN-E0903'` | A device does not complete an operation. |
| <a name="ErrorCode.AGENT_NOT_REACHED"></a>`AGENT_NOT_REACHED` | `'KILN-E0904'` | The guest agent does not respond. |
| <a name="ErrorCode.AGENT_REFUSED"></a>`AGENT_REFUSED` | `'KILN-E0905'` | The guest agent cannot carry out the request. |
| <a name="ErrorCode.FILES_NOT_COPIED"></a>`FILES_NOT_COPIED` | `'KILN-E0906'` | Files could not be read or written on the host. |
| <a name="ErrorCode.GUEST_PANICKED"></a>`GUEST_PANICKED` | `'KILN-E0907'` | The guest kernel panicked. |
| <a name="ErrorCode.DEVICE_NOT_RELEASED"></a>`DEVICE_NOT_RELEASED` | `'KILN-E0908'` | The guest has not released a device in time. |
| <a name="ErrorCode.AGENT_TOO_OLD"></a>`AGENT_TOO_OLD` | `'KILN-E0909'` | The guest agent is too old for the request. |
| <a name="ErrorCode.GUEST_DATA_TOO_LARGE"></a>`GUEST_DATA_TOO_LARGE` | `'KILN-E0910'` | The guest sent more data than permitted. |
| <a name="ErrorCode.PROGRAM_NOT_STARTED"></a>`PROGRAM_NOT_STARTED` | `'KILN-E0911'` | The program of a container image could not start, or its guest failed. |
| <a name="ErrorCode.ADDRESS_NOT_USABLE"></a>`ADDRESS_NOT_USABLE` | `'KILN-E1001'` | Kiln cannot listen on an address. |
| <a name="ErrorCode.CERTIFICATE_NOT_USABLE"></a>`CERTIFICATE_NOT_USABLE` | `'KILN-E1002'` | A certificate or key cannot be used. |
| <a name="ErrorCode.HOST_NOT_REACHED"></a>`HOST_NOT_REACHED` | `'KILN-E1003'` | The host of a remote VM cannot be reached, or the TLS handshake failed. |
| <a name="ErrorCode.NOT_POSSIBLE_REMOTELY"></a>`NOT_POSSIBLE_REMOTELY` | `'KILN-E1004'` | The operation works only on the host of the VM. |
| <a name="ErrorCode.ACCESS_DENIED"></a>`ACCESS_DENIED` | `'KILN-E1005'` | The server of a remote VM refused the access token or the certificate of the client. |
| <a name="ErrorCode.CONTAINER_IMAGE_NOT_FOUND"></a>`CONTAINER_IMAGE_NOT_FOUND` | `'KILN-E1101'` | The store has no such container image. |
| <a name="ErrorCode.CONTAINER_IMAGE_NOT_USABLE"></a>`CONTAINER_IMAGE_NOT_USABLE` | `'KILN-E1102'` | A container image is invalid, or Kiln does not support it. |
| <a name="ErrorCode.IMAGE_STORE_NOT_USABLE"></a>`IMAGE_STORE_NOT_USABLE` | `'KILN-E1103'` | The store for container images cannot be read or written. |
| <a name="ErrorCode.CONTAINER_IMAGE_IN_USE"></a>`CONTAINER_IMAGE_IN_USE` | `'KILN-E1104'` | A VM uses the disk of a container image. |
| <a name="ErrorCode.BOOT_FILES_NOT_FOUND"></a>`BOOT_FILES_NOT_FOUND` | `'KILN-E1105'` | The kernel or the guest agent for VMs from container images is not installed. |
| <a name="ErrorCode.CONTAINER_IMAGE_PLATFORM"></a>`CONTAINER_IMAGE_PLATFORM` | `'KILN-E1106'` | A container image does not support the architecture of the host. |
| <a name="ErrorCode.REGISTRY_CONTENT_WRONG"></a>`REGISTRY_CONTENT_WRONG` | `'KILN-E1107'` | A registry has sent content with a wrong digest. |
| <a name="ErrorCode.REGISTRY_ACCESS_DENIED"></a>`REGISTRY_ACCESS_DENIED` | `'KILN-E1108'` | A registry denies access to a container image. |
| <a name="ErrorCode.REGISTRY_RATE_LIMIT"></a>`REGISTRY_RATE_LIMIT` | `'KILN-E1109'` | A registry accepts no more requests from the user for now. |
| <a name="ErrorCode.REGISTRY_NOT_REACHABLE"></a>`REGISTRY_NOT_REACHABLE` | `'KILN-E1110'` | A registry cannot be reached. |
| <a name="ErrorCode.REGISTRY_RESPONSE"></a>`REGISTRY_RESPONSE` | `'KILN-E1111'` | A registry has failed, or does not follow the protocol. |
| <a name="ErrorCode.INTERNAL"></a>`INTERNAL` | `'KILN-E9901'` | A bug in Kiln. |

<a name="Event"></a>
### class Event

```python
Event(
    *,
    id: int,
    time: datetime,
    type: EventType,
    size: str | None = None,
    count: int | None = None,
    snapshot: str | None = None,
    written: str | None = None,
    disk: str | None = None,
    network: str | None = None,
    share: str | None = None,
    vhost_user: str | None = None,
    pmem: str | None = None,
    host_device: str | None = None,
    stop: Stop | None = None,
)
```

An event in the life of a VM.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="Event.id"></a>`id` | `int` | The number of the event. Numbers increase, also across processes of the same VM. |
| <a name="Event.time"></a>`time` | `datetime` | The time of the event, in UTC, in the format of RFC 3339. |
| <a name="Event.type"></a>`type` | `EventType` | What happened. |
| <a name="Event.size"></a>`size` | `str \| None` | How much memory the guest has, if it was resized, or how much memory and disks a snapshot is made of, if this is its progress. |
| <a name="Event.count"></a>`count` | `int \| None` | The number of vCPUs. |
| <a name="Event.snapshot"></a>`snapshot` | `str \| None` | The ID of the snapshot. |
| <a name="Event.written"></a>`written` | `str \| None` | The amount of memory and disk data that has been processed. The host may still have to write some of it to storage. |
| <a name="Event.disk"></a>`disk` | `str \| None` | The ID of the disk. |
| <a name="Event.network"></a>`network` | `str \| None` | The ID of the network card. |
| <a name="Event.share"></a>`share` | `str \| None` | The tag of the share. |
| <a name="Event.vhost_user"></a>`vhost_user` | `str \| None` | The ID of the vhost-user device. |
| <a name="Event.pmem"></a>`pmem` | `str \| None` | The ID of the pmem device. |
| <a name="Event.host_device"></a>`host_device` | `str \| None` | The ID of the device. |
| <a name="Event.stop"></a>`stop` | `Stop \| None` | How the VM ended, if it has. |

<a name="EventType"></a>
### class EventType

```python
class EventType(Word)
```

What happened to a VM.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="EventType.CREATED"></a>`CREATED` | `'created'` | The VM was created. |
| <a name="EventType.STARTED"></a>`STARTED` | `'started'` | The VM started. |
| <a name="EventType.PAUSED"></a>`PAUSED` | `'paused'` | The VM was paused. |
| <a name="EventType.RESUMED"></a>`RESUMED` | `'resumed'` | The VM resumed. |
| <a name="EventType.MEMORY_RESTORED"></a>`MEMORY_RESTORED` | `'memory-restored'` | All memory of the restored VM is present. The VM no longer needs the memory server or the memory files of the snapshots. |
| <a name="EventType.MEMORY_RESIZED"></a>`MEMORY_RESIZED` | `'memory-resized'` | The guest has reached the requested memory size. This event is sent once for each request, except for one that was superseded by a later request. A guest loses its hotplugged memory in a reboot, so the event is sent again when the guest has the memory again. |
| <a name="EventType.VCPUS_RESIZED"></a>`VCPUS_RESIZED` | `'vcpus-resized'` | The guest has the requested number of vCPUs. This event is sent once for each request, except for one that was superseded by a later request. |
| <a name="EventType.SNAPSHOT_PROGRESS"></a>`SNAPSHOT_PROGRESS` | `'snapshot-progress'` | A part of a snapshot was written. This event is sent at most twenty times for each snapshot, and never for one that completes within 100 ms. |
| <a name="EventType.DISK_ADDED"></a>`DISK_ADDED` | `'disk-added'` | A disk was added to the running VM. |
| <a name="EventType.DISK_REMOVED"></a>`DISK_REMOVED` | `'disk-removed'` | The guest has released a disk, and the VM no longer has it. |
| <a name="EventType.NETWORK_ADDED"></a>`NETWORK_ADDED` | `'network-added'` | A network card was added to the running VM. |
| <a name="EventType.NETWORK_REMOVED"></a>`NETWORK_REMOVED` | `'network-removed'` | The guest has released a network card, and the VM no longer has it. |
| <a name="EventType.SHARE_ADDED"></a>`SHARE_ADDED` | `'share-added'` | A shared directory was added to the running VM. |
| <a name="EventType.SHARE_REMOVED"></a>`SHARE_REMOVED` | `'share-removed'` | The guest has released a shared directory, and the VM no longer has it. |
| <a name="EventType.VHOST_USER_ADDED"></a>`VHOST_USER_ADDED` | `'vhost-user-added'` | A vhost-user device was added to the running VM. |
| <a name="EventType.VHOST_USER_REMOVED"></a>`VHOST_USER_REMOVED` | `'vhost-user-removed'` | The guest has released a vhost-user device, and the VM no longer has it. |
| <a name="EventType.PMEM_ADDED"></a>`PMEM_ADDED` | `'pmem-added'` | A pmem device was added to the running VM. |
| <a name="EventType.PMEM_REMOVED"></a>`PMEM_REMOVED` | `'pmem-removed'` | The guest has released a pmem device, and the VM no longer has it. |
| <a name="EventType.HOST_DEVICE_ADDED"></a>`HOST_DEVICE_ADDED` | `'host-device-added'` | A PCI device of the host was added to the running VM. |
| <a name="EventType.HOST_DEVICE_REMOVED"></a>`HOST_DEVICE_REMOVED` | `'host-device-removed'` | The guest has released a PCI device of the host, and the host can use it again. |
| <a name="EventType.SHUTDOWN_REQUESTED"></a>`SHUTDOWN_REQUESTED` | `'shutdown-requested'` | The guest was asked to shut down. |
| <a name="EventType.PANICKED"></a>`PANICKED` | `'panicked'` | The guest kernel panicked. The VM continues to run, unless `lifecycle.on_panic` is `stop`. |
| <a name="EventType.REBOOTED"></a>`REBOOTED` | `'rebooted'` | The guest rebooted, and the VM continues to run. |
| <a name="EventType.DEADLINE_PASSED"></a>`DEADLINE_PASSED` | `'deadline-passed'` | The deadline of the VM passed. A VM that was running is now paused or stopped, which the next event reports. |
| <a name="EventType.STOPPED"></a>`STOPPED` | `'stopped'` | The VM stopped. |
| <a name="EventType.MISSED"></a>`MISSED` | `'missed'` | Earlier events, up to this one, are no longer available. |

<a name="ForkedChild"></a>
### class ForkedChild

```python
ForkedChild(
    name: str,
    client: Client,
    process: HostProcess | None = None,
    error: ProblemError | None = None,
)
```

A child of a VM.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="ForkedChild.name"></a>`name` | `str` | The name of the child. |
| <a name="ForkedChild.client"></a>`client` | `Client` | A client of the child's process. Its requests wait until the VM exists. |
| <a name="ForkedChild.process"></a>`process` | `HostProcess \| None` | The process of the child, if it exists. |
| <a name="ForkedChild.error"></a>`error` | `ProblemError \| None` | The error if the host could not create the process. The child then does not exist. |

<a name="Forks"></a>
### class Forks

```python
Forks(vm: Vm, children: list[ForkedChild])
```

The result of a fork.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="Forks.vm"></a>`vm` | `Vm` | The current state of the parent. Its disks have new overlays if the guest had written data. |
| <a name="Forks.children"></a>`children` | `list[ForkedChild]` | The children in the order of the request. |

<a name="GuestConnection"></a>
### class GuestConnection

```python
GuestConnection(connection: Connection)
```

A connection to a TCP server in a guest, from [`Agent.connect`](#Agent.connect).

It has the most important methods of a `socket.socket`, so `http.client` can use it.
One thread can receive while another one sends.

`shutdown(socket.SHUT_WR)` ends the data for the server, which can still respond.
[`GuestConnection.close`](#GuestConnection.close) ends it as well. If the connection breaks before that, the server gets an error
instead of the end of the data. Likewise, [`GuestConnection.recv`](#GuestConnection.recv) returns no bytes only if the server has
sent all its data. Otherwise, it raises a [`GuestConnectionResetError`](#GuestConnectionResetError) or a
[`ConnectionLostError`](#ConnectionLostError), both of which are a `ConnectionError`.

<a name="GuestConnection.settimeout"></a>
#### GuestConnection.settimeout()

```python
settimeout(timeout: float | None) -> None
```

Sets the time limit in seconds of each further call. By default, there is none.

After the time limit, a call raises a `TimeoutError`. No received data is lost.

<a name="GuestConnection.gettimeout"></a>
#### GuestConnection.gettimeout()

```python
gettimeout() -> float | None
```

Returns the time limit in seconds.

<a name="GuestConnection.recv"></a>
#### GuestConnection.recv()

```python
recv(size: int) -> bytes
```

Receives at most this many bytes, or none if the server has sent all its data.

<a name="GuestConnection.recv_into"></a>
#### GuestConnection.recv_into()

```python
recv_into(buffer: bytearray | memoryview, size: int = 0) -> int
```

Receives bytes into a buffer, and returns their number.

<a name="GuestConnection.send"></a>
#### GuestConnection.send()

```python
send(content: bytes | bytearray | memoryview) -> int
```

Sends a part of the bytes, and returns its size.

<a name="GuestConnection.sendall"></a>
#### GuestConnection.sendall()

```python
sendall(content: bytes | bytearray | memoryview) -> None
```

Sends all of the bytes. After an error, a part of them may have been sent.

<a name="GuestConnection.shutdown"></a>
#### GuestConnection.shutdown()

```python
shutdown(how: int) -> None
```

Ends one direction or both, like `socket.socket.shutdown`.

<a name="GuestConnection.makefile"></a>
#### GuestConnection.makefile()

```python
makefile(mode: str = 'r', buffering: int = -1) -> io.BufferedIOBase
```

Returns a buffered file object for reading or writing: `mode` is "rb" or "wb".

The connection stays open until its file objects are closed, too.

<a name="GuestConnection.close"></a>
#### GuestConnection.close()

```python
close() -> None
```

Ends the data for the server, and closes the connection.

This waits up to 10 seconds if the server is slow to accept the data. If another thread is
sending, the server gets an error instead of the end of the data.

<a name="GuestConnectionResetError"></a>
### class GuestConnectionResetError

```python
class GuestConnectionResetError(AgentError, ConnectionResetError)
```

The server in the guest has aborted the connection.

<a name="GuestFileNotFoundError"></a>
### class GuestFileNotFoundError

```python
class GuestFileNotFoundError(AgentError, FileNotFoundError)
```

The program, file, directory or user does not exist in the guest.

<a name="GuestMemoryUse"></a>
### class GuestMemoryUse

```python
GuestMemoryUse(
    *,
    available: str | None = None,
    file_caches: str | None = None,
    free: str | None = None,
    major_faults: int | None = None,
    minor_faults: int | None = None,
    out_of_memory_kills: int | None = None,
    swapped_in: str | None = None,
    swapped_out: str | None = None,
    total: str | None = None,
)
```

Memory statistics reported by the guest.

The guest is not trusted, and may omit any of them.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="GuestMemoryUse.available"></a>`available` | `str \| None` | Memory that programs can still obtain without swapping. |
| <a name="GuestMemoryUse.file_caches"></a>`file_caches` | `str \| None` | Memory that caches file contents and can be reclaimed. |
| <a name="GuestMemoryUse.free"></a>`free` | `str \| None` | Unused memory. |
| <a name="GuestMemoryUse.major_faults"></a>`major_faults` | `int \| None` | The number of page faults since boot that waited for a disk. |
| <a name="GuestMemoryUse.minor_faults"></a>`minor_faults` | `int \| None` | The number of all other page faults since boot. |
| <a name="GuestMemoryUse.out_of_memory_kills"></a>`out_of_memory_kills` | `int \| None` | The number of processes that the guest kernel has killed for lack of memory since boot. |
| <a name="GuestMemoryUse.swapped_in"></a>`swapped_in` | `str \| None` | The amount of data read from swap space since boot. |
| <a name="GuestMemoryUse.swapped_out"></a>`swapped_out` | `str \| None` | The amount of data written to swap space since boot. |
| <a name="GuestMemoryUse.total"></a>`total` | `str \| None` | The memory usable by the guest, without what its kernel reserves at boot. Linux includes the balloon only if `deflate_on_oom` is set. |

<a name="GuestPermissionError"></a>
### class GuestPermissionError

```python
class GuestPermissionError(AgentError, PermissionError)
```

The guest denied the permission for the operation.

<a name="HostDeviceSpec"></a>
### class HostDeviceSpec

```python
HostDeviceSpec(*, address: str, id: str | None = None)
```

A PCI device of the host that the guest uses with its own driver, such as an NVMe disk, a
network card or a virtual function of one.

The device must be bound to `vfio-pci`, and belongs to the VM as long as the VM exists.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="HostDeviceSpec.address"></a>`address` | `str` | The PCI address on the host, such as `0000:01:00.0`. `lspci -D` lists the addresses. |
| <a name="HostDeviceSpec.id"></a>`id` | `str \| None` | The ID of the device. The default is `host0` for the first device. |

<a name="HostProcess"></a>
### class HostProcess

```python
HostProcess(*, id: int)
```

A process on the host.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="HostProcess.id"></a>`id` | `int` | The process ID. |

<a name="HugePages"></a>
### class HugePages

```python
class HugePages(Word)
```

The pages of the host that contain guest memory.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="HugePages.TRANSPARENT"></a>`TRANSPARENT` | `'transparent'` | Huge pages of 2 MiB if the host has free ones, and otherwise pages of 4 KiB. |
| <a name="HugePages.OFF"></a>`OFF` | `'off'` | Pages of 4 KiB. An idle guest needs less memory of the host, but every guest is slower. |
| <a name="HugePages.RESERVED_2MIB"></a>`RESERVED_2MIB` | `'reserved-2MiB'` | Pages of 2 MiB that the administrator has reserved (`vm.nr_hugepages`). The host sets all memory of the VM aside until the VM is removed. |
| <a name="HugePages.RESERVED_1GIB"></a>`RESERVED_1GIB` | `'reserved-1GiB'` | Like `reserved-2MiB`, with pages of 1 GiB. |

<a name="InvalidResponseError"></a>
### class InvalidResponseError

```python
class InvalidResponseError(KilnError)
```

The response is invalid: the server is not Kiln, or its version is too new.

<a name="IoOverrides"></a>
### class IoOverrides

```python
IoOverrides(*, workers: int | None = None)
```

Changed settings of the I/O threads.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="IoOverrides.workers"></a>`workers` | `int \| None` | The number of threads that serve device queues. |

<a name="IoSpec"></a>
### class IoSpec

```python
IoSpec(*, workers: int = 1)
```

Settings of the I/O threads.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="IoSpec.workers"></a>`workers` | `int` | The number of threads that serve device queues. |

<a name="Jail"></a>
### class Jail

```python
Jail(
    *,
    root: str | os.PathLike[str],
    user: int,
    group: int | None = None,
    socket: str = '/run/api.sock',
    network_namespace: str | os.PathLike[str] | None = None,
    control_group: str | None = None,
    control_group_limits: Mapping[str, str] = dict(),
    open_files: int | None = None,
    file_size: str | None = None,
)
```

The isolation of the process of a VM.

A guest that escapes from its VM cannot access the host. The process sees only the files in the
root directory, and runs as an unprivileged user. All paths in its requests, such as those in a
[`VmSpec`](#VmSpec), are relative to the jail. The caller must place the files of the VM there,
and make writable files belong to the user. The files are not removed with the VM.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="Jail.root"></a>`root` | `str \| os.PathLike[str]` | The directory that becomes the root of the file system. |
| <a name="Jail.user"></a>`user` | `int` | The user ID of the process. Each VM should have its own user, because processes of the same user can access each other. |
| <a name="Jail.group"></a>`group` | `int \| None` | The group ID of the process. The default is the same number as the user ID. |
| <a name="Jail.socket"></a>`socket` | `str` | The path of the API socket in the jail. |
| <a name="Jail.network_namespace"></a>`network_namespace` | `str \| os.PathLike[str] \| None` | The network namespace to join, such as `/run/netns/web`. The default is a new, empty one. |
| <a name="Jail.control_group"></a>`control_group` | `str \| None` | The control group (version 2) to join, such as `kiln/web`. It is created if it does not exist. |
| <a name="Jail.control_group_limits"></a>`control_group_limits` | `Mapping[str, str]` | The limits of the control group by file name, such as `{"memory.max": "1G"}`. |
| <a name="Jail.open_files"></a>`open_files` | `int \| None` | The maximum number of open files of the process. |
| <a name="Jail.file_size"></a>`file_size` | `str \| None` | The maximum size of files that the process writes, such as `10GiB`. |

<a name="Jail.path"></a>
#### Jail.path()

```python
path(path: str) -> Path
```

Converts a path in the jail to a path on the host.

Do not follow links in the jail after the VM has run. A guest that escaped from its VM can
have created links to locations outside the jail.

<a name="Jail.arguments"></a>
#### Jail.arguments()

```python
arguments() -> list[str]
```

Returns the command-line arguments for the jail.

<a name="KilnError"></a>
### class KilnError

```python
class KilnError(Exception)
```

The base class of all errors, except `TimeoutError` and invalid arguments.

<a name="LaunchError"></a>
### class LaunchError

```python
class LaunchError(KilnError)
```

A Kiln process did not start.

<a name="LayerCounts"></a>
### class LayerCounts

```python
LayerCounts(*, listed: int, unlisted: int)
```

The numbers of the layers of a disk at the start of a merge.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="LayerCounts.listed"></a>`listed` | `int` | The number of layers in the spec of the disk. They are below the merged layer. |
| <a name="LayerCounts.unlisted"></a>`unlisted` | `int` | The number of layers in the file. The file stays empty if this is 0. |

<a name="LayerServerSpec"></a>
### class LayerServerSpec

```python
LayerServerSpec(
    *,
    on_timeout: OnDiskTimeout = OnDiskTimeout.FAIL,
    socket: str,
    timeout_ms: int | None = None,
)
```

A disk server that provides layers on demand.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="LayerServerSpec.on_timeout"></a>`on_timeout` | `OnDiskTimeout` | The action if a read exceeds the timeout. |
| <a name="LayerServerSpec.socket"></a>`socket` | `str` | The path of the Unix socket of the disk server. |
| <a name="LayerServerSpec.timeout_ms"></a>`timeout_ms` | `int \| None` | How long a read of the guest waits for the server, in milliseconds. The same limit applies to the connection for each layer before the guest runs. The default is 60000. |

<a name="LifecycleOverrides"></a>
### class LifecycleOverrides

```python
LifecycleOverrides(
    *,
    deadline: DeadlineSpec | None = None,
    forkable: bool | None = None,
    on_panic: OnPanic | None = None,
    on_reboot: OnReboot | None = None,
    on_stop: OnStop | None = None,
    panic_dump: str | None = None,
    panic_snapshot: str | None = None,
    shutdown_timeout_ms: int | None = None,
)
```

Changed reactions to lifecycle events of a VM.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="LifecycleOverrides.deadline"></a>`deadline` | `DeadlineSpec \| None` | The deadline, which counts from the creation of the new VM. By default, it is as long as that of the saved VM. An empty deadline removes it. |
| <a name="LifecycleOverrides.forkable"></a>`forkable` | `bool \| None` | Whether the VM can be forked while it runs. |
| <a name="LifecycleOverrides.on_panic"></a>`on_panic` | `OnPanic \| None` | The reaction to a panic of the guest kernel. |
| <a name="LifecycleOverrides.on_reboot"></a>`on_reboot` | `OnReboot \| None` | The reaction to a reboot of the guest. |
| <a name="LifecycleOverrides.on_stop"></a>`on_stop` | `OnStop \| None` | What the process does after the VM has stopped. The default is `stay`, regardless of the saved VM. |
| <a name="LifecycleOverrides.panic_dump"></a>`panic_dump` | `str \| None` | The file for a crash dump when the guest kernel panics. |
| <a name="LifecycleOverrides.panic_snapshot"></a>`panic_snapshot` | `str \| None` | The directory for a snapshot of the VM when the guest kernel panics. |
| <a name="LifecycleOverrides.shutdown_timeout_ms"></a>`shutdown_timeout_ms` | `int \| None` | Time limit for a graceful shutdown, in milliseconds. |

<a name="LifecycleSpec"></a>
### class LifecycleSpec

```python
LifecycleSpec(
    *,
    deadline: DeadlineSpec | None = None,
    forkable: bool = False,
    hotplug: bool = False,
    on_panic: OnPanic = OnPanic.CONTINUE,
    on_reboot: OnReboot = OnReboot.STOP,
    on_stop: OnStop | None = None,
    panic_dump: str | None = None,
    panic_snapshot: str | None = None,
    shutdown_timeout_ms: int = 10000,
)
```

Reactions to lifecycle events of a VM.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="LifecycleSpec.deadline"></a>`deadline` | `DeadlineSpec \| None` | The deadline at which Kiln pauses or kills the VM, unless a client extends it before. It holds without any client, so it also limits a VM that nobody controls any more. |
| <a name="LifecycleSpec.forkable"></a>`forkable` | `bool` | Whether the VM can be forked while it runs. The seccomp filter of a forkable VM allows more system calls, which a compromised process could also use. |
| <a name="LifecycleSpec.hotplug"></a>`hotplug` | `bool` | Whether devices, such as disks and network cards, can be added and removed while the VM runs. The guest then has 31 hotplug slots, and the seccomp filter allows more system calls, as with `forkable`. |
| <a name="LifecycleSpec.on_panic"></a>`on_panic` | `OnPanic` | The reaction to a panic of the guest kernel. Kiln learns of it if the kernel has a driver for the pvpanic device. |
| <a name="LifecycleSpec.on_reboot"></a>`on_reboot` | `OnReboot` | The reaction to a reboot of the guest. |
| <a name="LifecycleSpec.on_stop"></a>`on_stop` | `OnStop \| None` | What the process does after the VM has stopped. The default is `exit` for `kiln run` and `stay` otherwise. |
| <a name="LifecycleSpec.panic_dump"></a>`panic_dump` | `str \| None` | The file for a crash dump when the guest kernel panics: an ELF core file for debuggers such as `crash` and `drgn`. Kiln creates the file with the VM. It stays empty until the first panic, and always contains the dump of the last one. The dump contains all secrets in the memory of the guest. |
| <a name="LifecycleSpec.panic_snapshot"></a>`panic_snapshot` | `str \| None` | The directory for a snapshot of the VM when the guest kernel panics. Kiln creates the files with the VM. They stay empty until the first panic, and later panics do not replace the snapshot. It contains the memory and all disks with an overlay, and can be restored like any other. It cannot be combined with `panic_dump`. |
| <a name="LifecycleSpec.shutdown_timeout_ms"></a>`shutdown_timeout_ms` | `int` | Time limit for a graceful shutdown, in milliseconds. It applies when the process of the VM receives a signal such as `SIGTERM`, and to `kiln stop`. The VM is then killed. |

<a name="LifecycleUpdate"></a>
### class LifecycleUpdate

```python
LifecycleUpdate(*, deadline: DeadlineSpec | None = None)
```

Changes to the reactions to lifecycle events.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="LifecycleUpdate.deadline"></a>`deadline` | `DeadlineSpec \| None` | The new deadline, which counts from now. An empty deadline removes it. The VM can be in any state. A VM that was paused at its deadline stays paused until a client resumes it. |

<a name="MemoryLoad"></a>
### class MemoryLoad

```python
class MemoryLoad(Word)
```

When the memory of a snapshot is read.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="MemoryLoad.LAZY"></a>`LAZY` | `'lazy'` | Each page is read when the guest first accesses it, so the guest runs at once. The snapshot must not change while the VM exists. |
| <a name="MemoryLoad.EAGER"></a>`EAGER` | `'eager'` | All memory is read before the guest runs. The snapshot can then be removed. |

<a name="MemoryOverrides"></a>
### class MemoryOverrides

```python
MemoryOverrides(
    *,
    huge_pages: HugePages | None = None,
    prefault: bool | None = None,
    shared: bool | None = None,
    track_changes: bool | None = None,
)
```

Changed settings of guest memory.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="MemoryOverrides.huge_pages"></a>`huge_pages` | `HugePages \| None` | The pages of the host that contain the memory. |
| <a name="MemoryOverrides.prefault"></a>`prefault` | `bool \| None` | Whether the host allocates all memory before the guest runs. |
| <a name="MemoryOverrides.shared"></a>`shared` | `bool \| None` | Whether other processes can receive the memory, so that vhost-user devices can be added while the VM runs. |
| <a name="MemoryOverrides.track_changes"></a>`track_changes` | `bool \| None` | Whether to track changes to memory from now on, so that snapshots can be incremental to the one that the VM is restored from. |

<a name="MemorySpec"></a>
### class MemorySpec

```python
MemorySpec(
    *,
    huge_pages: HugePages | None = None,
    max: str | None = None,
    prefault: bool | None = None,
    shared: bool | None = None,
    size: str = '512MiB',
    track_changes: bool = False,
)
```

The memory of a VM.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="MemorySpec.huge_pages"></a>`huge_pages` | `HugePages \| None` | The pages of the host that contain the memory. |
| <a name="MemorySpec.max"></a>`max` | `str \| None` | The maximum size while the VM runs. By default, the size is fixed. The difference from `size` must be a multiple of the step: 2MiB for a `max` of up to 1GiB, and more for a larger one, such as 8MiB for 4GiB. The guest needs a virtio-mem driver. |
| <a name="MemorySpec.prefault"></a>`prefault` | `bool \| None` | Whether the host allocates all memory before the guest starts. By default, it allocates each page at the first use. A restore then reads all memory before the guest runs. |
| <a name="MemorySpec.shared"></a>`shared` | `bool \| None` | Whether other processes can receive the memory, so that vhost-user devices can be added while the VM runs. The memory of a VM with such devices in `vhost_user` is always shared. Shared memory has no transparent huge pages, and a restore reads all of it before the guest runs. |
| <a name="MemorySpec.size"></a>`size` | `str` | The size at boot, a multiple of 4KiB. With a `max`, the size can be changed while the VM runs, but not to less than the size at boot. |
| <a name="MemorySpec.track_changes"></a>`track_changes` | `bool` | Whether to track changes to memory from the first snapshot or restore on, so that later snapshots can be incremental. Tracking makes the guest slower. The back ends of vhost-user devices must then be able to log their writes. |

<a name="MemoryState"></a>
### class MemoryState

```python
class MemoryState(Word)
```

Whether all memory of the guest is present.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="MemoryState.RESIDENT"></a>`RESIDENT` | `'resident'` | All memory is present, and the VM does not depend on a snapshot. |
| <a name="MemoryState.MAPPED"></a>`MAPPED` | `'mapped'` | All memory is present, but pages that the guest has not written to are mapped from the snapshot files, which must not change. |
| <a name="MemoryState.RESTORING"></a>`RESTORING` | `'restoring'` | Some memory has not been loaded yet from the snapshot files or the memory server. |

<a name="MemoryUpdate"></a>
### class MemoryUpdate

```python
MemoryUpdate(*, size: str | None = None)
```

Changes to the memory of a VM.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="MemoryUpdate.size"></a>`size` | `str \| None` | The new target size, from the size at boot up to `max` in the spec. The change is asynchronous, and the guest keeps memory that it cannot free. |

<a name="NetworkBackend"></a>
### class NetworkBackend

```python
class NetworkBackend(Word)
```

The host side of a network card.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="NetworkBackend.TAP"></a>`TAP` | `'tap'` | An existing tap device. |
| <a name="NetworkBackend.AUTOMATIC"></a>`AUTOMATIC` | `'automatic'` | A network that Kiln creates, and removes with the VM. The guest can reach whatever the host can, but no other VM in such a network. Only the host can reach the guest. |
| <a name="NetworkBackend.USER"></a>`USER` | `'user'` | A userspace network stack, `passt`, or `gvproxy` on macOS. Kiln starts it, and it ends with the VM. On Linux, it can also already run at `socket`. It requires no privileges. The host reaches only the published `ports` of the guest. |

<a name="NetworkError"></a>
### class NetworkError

```python
class NetworkError(KilnError)
```

The `kiln` program did not create the requested networks.

<a name="NetworkOverrides"></a>
### class NetworkOverrides

```python
NetworkOverrides(
    *,
    backend: NetworkBackend | None = None,
    ports: list[str] | None = None,
    rate_limit_group: str | None = None,
    reach: list[str] | None = None,
    receive_rate_limit: RateLimitSpec | None = None,
    send_rate_limit: RateLimitSpec | None = None,
    socket: str | None = None,
    tap: str | None = None,
    vhost: bool | None = None,
)
```

The changed host side of a network card.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="NetworkOverrides.backend"></a>`backend` | `NetworkBackend \| None` | The kind of network. The default is `tap` if only `tap` is given, and `user` if only `socket` is given. |
| <a name="NetworkOverrides.ports"></a>`ports` | `list[str] \| None` | The published ports of a `user` network, replacing all previous ones. |
| <a name="NetworkOverrides.rate_limit_group"></a>`rate_limit_group` | `str \| None` | The name of the entry of `rate_limits` that the card shares with other devices. |
| <a name="NetworkOverrides.reach"></a>`reach` | `list[str] \| None` | The destinations that the guest may reach. |
| <a name="NetworkOverrides.receive_rate_limit"></a>`receive_rate_limit` | `RateLimitSpec \| None` | The rate limit for frames to the guest. An empty limit removes it. |
| <a name="NetworkOverrides.send_rate_limit"></a>`send_rate_limit` | `RateLimitSpec \| None` | The rate limit for frames from the guest. An empty limit removes it. |
| <a name="NetworkOverrides.socket"></a>`socket` | `str \| None` | The Unix socket of a running `passt`, for the backend `user`. It replaces the published ports. With `backend = "user"` and without a socket, Kiln starts `passt`. |
| <a name="NetworkOverrides.tap"></a>`tap` | `str \| None` | The name of the tap device. Its MTU must be the same as before. |
| <a name="NetworkOverrides.vhost"></a>`vhost` | `bool \| None` | Whether the host kernel serves the queues, with vhost-net. A new `backend` other than `tap` disables it. |

<a name="NetworkSpec"></a>
### class NetworkSpec

```python
NetworkSpec(
    *,
    backend: NetworkBackend = NetworkBackend.TAP,
    id: str | None = None,
    mac: str | None = None,
    ports: list[str] = list(),
    queues: int | None = None,
    rate_limit_group: str | None = None,
    reach: list[str] | None = None,
    receive_rate_limit: RateLimitSpec | None = None,
    send_rate_limit: RateLimitSpec | None = None,
    socket: str | None = None,
    tap: str | None = None,
    vhost: bool = False,
)
```

A network card.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="NetworkSpec.backend"></a>`backend` | `NetworkBackend` | The host side of the card. |
| <a name="NetworkSpec.id"></a>`id` | `str \| None` | The ID of the card. The default is `net0` for the first card. |
| <a name="NetworkSpec.mac"></a>`mac` | `str \| None` | The MAC address of the card. The default is a generated address. |
| <a name="NetworkSpec.ports"></a>`ports` | `list[str]` | The ports of the host that forward to the guest, if the backend is `user`. `8080:80` forwards port 8080 of the host's loopback address to port 80 of the guest. `0.0.0.0:8080:80` accepts connections on every IPv4 address of the host, and on macOS also on every IPv6 address. `udp:5353:53` forwards UDP. Not available together with `socket`, because the program at the socket publishes the ports. |
| <a name="NetworkSpec.queues"></a>`queues` | `int \| None` | The number of queue pairs, each with a queue for either direction. With several pairs, the vCPUs of the guest send and receive in parallel, and the threads of `io.workers` serve them. Linux uses at most one for each vCPU. Not available for the backend `user`, and a device of the backend `tap` must have the flag `multi_queue`. All pairs share the rate limits. |
| <a name="NetworkSpec.rate_limit_group"></a>`rate_limit_group` | `str \| None` | The name of the entry of `rate_limits` that the card shares with other devices, for both directions together. That limit applies in addition to those of the card. |
| <a name="NetworkSpec.reach"></a>`reach` | `list[str] \| None` | The destinations that the guest may reach. Not available for the backend `tap`. An empty list allows none, and without a list the guest can reach everything. `internet` allows all addresses outside private networks, `dns` the name server that Kiln gives to the guest, which `internet` includes. `github.com` and `*.github.com` allow the public addresses of a domain name and of its subdomains, and looking them up. Any other entry is an address or a network, such as `10.0.0.0/8`. A protocol and ports can restrict an entry, as in `tcp:10.0.0.5:5432`. The guest can always answer the host. The list can be changed while the VM runs. |
| <a name="NetworkSpec.receive_rate_limit"></a>`receive_rate_limit` | `RateLimitSpec \| None` | The rate limit for frames to the guest. The host drops frames if too many are waiting. |
| <a name="NetworkSpec.send_rate_limit"></a>`send_rate_limit` | `RateLimitSpec \| None` | The rate limit for frames from the guest. Frames over the limit wait in the guest's queue. |
| <a name="NetworkSpec.socket"></a>`socket` | `str \| None` | The Unix socket of a running `passt` or of another program with the same protocol, if the backend is `user`. Kiln connects to it once for each start of the VM. The default is a new `passt` process, which Kiln starts. A socket requires Linux. |
| <a name="NetworkSpec.tap"></a>`tap` | `str \| None` | The name of the tap device, if the backend is `tap`. |
| <a name="NetworkSpec.vhost"></a>`vhost` | `bool` | Whether the host kernel serves the queues, with vhost-net. Round trips then take less time, and the guest sends faster over TCP, but transfers fewer small packets per second. Requires `/dev/vhost-net` and the backend `tap`. Not available together with rate limits for the card, `metadata` or `memory.max`. |

<a name="NetworkUpdate"></a>
### class NetworkUpdate

```python
NetworkUpdate(
    *,
    reach: list[str] | None = None,
    receive_rate_limit: RateLimitSpec | None = None,
    send_rate_limit: RateLimitSpec | None = None,
)
```

Changes to a network card.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="NetworkUpdate.reach"></a>`reach` | `list[str] \| None` | The new list of destinations that the guest may reach, if Kiln created the network. The list also applies to existing connections. `["everything"]` removes the restriction. |
| <a name="NetworkUpdate.receive_rate_limit"></a>`receive_rate_limit` | `RateLimitSpec \| None` | The new rate limit for frames to the guest. An empty limit removes it. |
| <a name="NetworkUpdate.send_rate_limit"></a>`send_rate_limit` | `RateLimitSpec \| None` | The new rate limit for frames from the guest. An empty limit removes it. |

<a name="NotConnectedError"></a>
### class NotConnectedError

```python
class NotConnectedError(KilnError, ConnectionError)
```

No process listens on the socket or the address: the VM does not exist yet or any more.

A VM on another host can have other causes, such as an invalid certificate.

<a name="NotPossibleRemotelyError"></a>
### class NotPossibleRemotelyError

```python
class NotPossibleRemotelyError(KilnError)
```

The request requires open files, which cannot be sent to another host.

<a name="OnDiskTimeout"></a>
### class OnDiskTimeout

```python
class OnDiskTimeout(Word)
```

The action if a read exceeds the timeout of a disk server.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="OnDiskTimeout.FAIL"></a>`FAIL` | `'fail'` | The read fails with an I/O error. Many file systems become read-only in this case. |
| <a name="OnDiskTimeout.STOP"></a>`STOP` | `'stop'` | The VM stops. The guest never sees an error. |

<a name="OnPanic"></a>
### class OnPanic

```python
class OnPanic(Word)
```

The reaction to a panic of the guest kernel.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="OnPanic.CONTINUE"></a>`CONTINUE` | `'continue'` | The guest continues. Its kernel can save a crash dump, and then reboots or halts. The VM of a halted guest keeps running. |
| <a name="OnPanic.STOP"></a>`STOP` | `'stop'` | The VM stops at once. |

<a name="OnReboot"></a>
### class OnReboot

```python
class OnReboot(Word)
```

The reaction to a reboot of the guest.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="OnReboot.STOP"></a>`STOP` | `'stop'` | The VM stops. By default, a kernel panic also causes a reboot. |
| <a name="OnReboot.RESTART"></a>`RESTART` | `'restart'` | The VM continues to run, and the guest boots again. |

<a name="OnStop"></a>
### class OnStop

```python
class OnStop(Word)
```

What the process of a VM does after the VM has stopped, for any reason.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="OnStop.EXIT"></a>`EXIT` | `'exit'` | The process exits. Its exit code and last message give the reason. |
| <a name="OnStop.STAY"></a>`STAY` | `'stay'` | The process continues to serve the API, which gives the reason, until the VM is deleted. |

<a name="OutputTooLargeError"></a>
### class OutputTooLargeError

```python
class OutputTooLargeError(AgentError)
```

A command has written more than the maximum size of its output, and was killed.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="OutputTooLargeError.stdout"></a>`stdout` | `None` | The beginning of the standard output, after [`Agent.run`](#Agent.run). |
| <a name="OutputTooLargeError.stderr"></a>`stderr` | `None` | The beginning of the standard error, after [`Agent.run`](#Agent.run). |

<a name="Overlay"></a>
### class Overlay

```python
Overlay(
    path: str | os.PathLike[str] | None = None,
    temporary_directory: str | os.PathLike[str] | None = None,
)
```

A new overlay for a disk, which receives all later writes of the guest.

Exactly one of the fields must be set.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="Overlay.path"></a>`path` | `str \| os.PathLike[str] \| None` | The path of a file that does not exist yet. |
| <a name="Overlay.temporary_directory"></a>`temporary_directory` | `str \| os.PathLike[str] \| None` | The directory for an unnamed overlay that is deleted with the VM. |

<a name="PmemOverrides"></a>
### class PmemOverrides

```python
PmemOverrides(*, path: str | None = None, rate_limit: RateLimitSpec | None = None)
```

The changed host side of a pmem device.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="PmemOverrides.path"></a>`path` | `str \| None` | The path of the image or block device. Its size and contents must be the same as at the time of the snapshot. |
| <a name="PmemOverrides.rate_limit"></a>`rate_limit` | `RateLimitSpec \| None` | The rate limit for syncs of the image. An empty limit removes it. |

<a name="PmemSpec"></a>
### class PmemSpec

```python
PmemSpec(
    *,
    id: str | None = None,
    path: str,
    rate_limit: RateLimitSpec | None = None,
    read_only: bool = False,
)
```

An image file or block device that the guest accesses as persistent memory, without a copy in
its own page cache if it mounts the file system with `dax`.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="PmemSpec.id"></a>`id` | `str \| None` | The ID of the device. The default is `pmem0` for the first device. |
| <a name="PmemSpec.path"></a>`path` | `str` | The path of the raw image or block device. If it is writable, its size must be a multiple of 2 MiB. |
| <a name="PmemSpec.rate_limit"></a>`rate_limit` | `RateLimitSpec \| None` | The rate limit for syncs of the image: only `operations` and `operations_burst`. Reads and writes cannot be limited, because the guest accesses the memory directly. |
| <a name="PmemSpec.read_only"></a>`read_only` | `bool` | Whether the guest can only read. Any number of VMs can then use the same image, and share its pages in the memory of the host. A writable image belongs to one VM. |

<a name="PmemUpdate"></a>
### class PmemUpdate

```python
PmemUpdate(*, rate_limit: RateLimitSpec | None = None)
```

Changes to a pmem device.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="PmemUpdate.rate_limit"></a>`rate_limit` | `RateLimitSpec \| None` | The new rate limit for syncs of the image: only `operations` and `operations_burst`. An empty limit removes it. |

<a name="PortClosedError"></a>
### class PortClosedError

```python
class PortClosedError(KilnError)
```

The guest is running, but no program listens on the port.

<a name="Problem"></a>
### class Problem

```python
Problem(
    *,
    code: str,
    detail: str,
    fix: str | None = None,
    pointer: str | None = None,
    status: int,
    title: str,
    type: str,
)
```

The cause of an error, and how to fix it.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="Problem.code"></a>`code` | `str` | The error code, such as `KILN-E0201`. A code never changes its meaning. |
| <a name="Problem.detail"></a>`detail` | `str` | What failed, and why. |
| <a name="Problem.fix"></a>`fix` | `str \| None` | How to fix this instance of the error, if there is more to say than in the documentation of the code. |
| <a name="Problem.pointer"></a>`pointer` | `str \| None` | The invalid field of the request, as a JSON Pointer. |
| <a name="Problem.status"></a>`status` | `int` | The HTTP status. |
| <a name="Problem.title"></a>`title` | `str` | A short description of the code. |
| <a name="Problem.type"></a>`type` | `str` | The URL of the documentation of the code. |

<a name="ProblemError"></a>
### class ProblemError

```python
ProblemError(problem: Problem)
```

An error that Kiln has reported. Its code identifies the cause.

For example:

```python
try:
    client.start("web")
except kiln.ProblemError as error:
    if error.code != kiln.ErrorCode.VM_NOT_FOUND:
        raise
```

| Attribute | Type or value | Description |
|---|---|---|
| <a name="ProblemError.problem"></a>`problem` |  | The details: the failed operation, the cause and the fix. |
| <a name="ProblemError.code"></a>`code` | `ErrorCode` | The stable error code. |

<a name="Process"></a>
### class Process

```python
Process(
    socket: str | os.PathLike[str],
    process: subprocess.Popen[bytes],
    *,
    timeout: float | None = None,
    launch_id: str | None = None,
)
```

A Kiln process that this program has started, together with a client for its API.

A `with` statement kills the process and its VM at its end. Otherwise the process ends when
its VM is deleted, and survives the end of this program.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="Process.socket"></a>`socket` | `str` | The path of the socket. |
| <a name="Process.process"></a>`process` |  | The process. |

<a name="Process.kill"></a>
#### Process.kill()

```python
kill() -> None
```

Kills the process together with its VM, and waits until the process has ended.

The `command` of the launch can be a wrapper that runs Kiln in another process, such as
`sudo` or a shell script, and that does not pass SIGKILL on. This method then deletes the
VM over the API, and kills the wrapper if it has not ended after 1 s. A process of Kiln that
has no VM yet only ends if the wrapper passes SIGTERM on.

<a name="RateLimitSpec"></a>
### class RateLimitSpec

```python
RateLimitSpec(
    *,
    bandwidth: str | None = None,
    bandwidth_burst: str | None = None,
    operations: int | None = None,
    operations_burst: int | None = None,
)
```

A rate limit for a device or a group of devices. Requests over the limit wait.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="RateLimitSpec.bandwidth"></a>`bandwidth` | `str \| None` | The number of bytes per second. The default is unlimited. |
| <a name="RateLimitSpec.bandwidth_burst"></a>`bandwidth_burst` | `str \| None` | The number of bytes allowed at once after a period below the limit. The default is the amount for 100 ms. |
| <a name="RateLimitSpec.operations"></a>`operations` | `int \| None` | The number of disk requests or network frames per second, of any size. The default is unlimited. |
| <a name="RateLimitSpec.operations_burst"></a>`operations_burst` | `int \| None` | The number of operations allowed at once after a period below the limit. The default is the amount for 100 ms. |

<a name="ReceiveVm"></a>
### class ReceiveVm

```python
ReceiveVm(*, overrides: SpecOverrides = SpecOverrides())
```

A request to receive a VM from another process.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="ReceiveVm.overrides"></a>`overrides` | `SpecOverrides` | Changes of the host resources in the spec of the VM, such as the paths of its sockets. |

<a name="SavedClock"></a>
### class SavedClock

```python
class SavedClock(Word)
```

The clocks of a guest after a restore.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="SavedClock.CATCH_UP"></a>`CATCH_UP` | `'catch-up'` | The time since the snapshot has passed, as if the guest had been paused. The wall clock is correct, and due timers expire at once. On aarch64, at most 10 seconds pass, and the wall clock is behind by the rest. |
| <a name="SavedClock.CONTINUE"></a>`CONTINUE` | `'continue'` | No time has passed. Timers have the same time left as before, and the wall clock is behind until something in the guest sets it. |

<a name="SerialOutput"></a>
### class SerialOutput

```python
class SerialOutput(Word)
```

The destination of a serial port's output.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="SerialOutput.TERMINAL"></a>`TERMINAL` | `'terminal'` | The standard output of Kiln. Its standard input is the input of the serial port. |
| <a name="SerialOutput.FILE"></a>`FILE` | `'file'` | A file. |
| <a name="SerialOutput.FIFO"></a>`FIFO` | `'fifo'` | A FIFO, which is created if it does not exist. The guest never waits for a reader: the oldest unread output is dropped. |
| <a name="SerialOutput.NONE"></a>`NONE` | `'none'` | No destination. |

<a name="SerialOverrides"></a>
### class SerialOverrides

```python
SerialOverrides(
    *,
    keep: str | None = None,
    output: SerialOutput | None = None,
    path: str | None = None,
    rate_limit: RateLimitSpec | None = None,
)
```

The changed destination of a serial port's output.

An `output` replaces all settings of the saved VM.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="SerialOverrides.keep"></a>`keep` | `str \| None` | How much of the newest output a file keeps. |
| <a name="SerialOverrides.output"></a>`output` | `SerialOutput \| None` | The destination of the guest's output. |
| <a name="SerialOverrides.path"></a>`path` | `str \| None` | The path of the file or FIFO. |
| <a name="SerialOverrides.rate_limit"></a>`rate_limit` | `RateLimitSpec \| None` | The rate limit of the guest's output. |

<a name="SerialSpec"></a>
### class SerialSpec

```python
SerialSpec(
    *,
    keep: str | None = None,
    output: SerialOutput = SerialOutput.TERMINAL,
    path: str | None = None,
    rate_limit: RateLimitSpec | None = None,
)
```

The serial port of a VM.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="SerialSpec.keep"></a>`keep` | `str \| None` | How much of the newest output a file keeps. The default is all output, except for the log of a background VM, which keeps 4 MiB. |
| <a name="SerialSpec.output"></a>`output` | `SerialOutput` | The destination of the guest's output. |
| <a name="SerialSpec.path"></a>`path` | `str \| None` | The path of the file or FIFO, if `output` is `file` or `fifo`. |
| <a name="SerialSpec.rate_limit"></a>`rate_limit` | `RateLimitSpec \| None` | The rate limit of the guest's output, of which only `bandwidth` applies. The guest never waits: the oldest output over the limit is dropped. |

<a name="SerialUpdate"></a>
### class SerialUpdate

```python
SerialUpdate(*, rate_limit: RateLimitSpec | None = None)
```

Changes to the serial port.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="SerialUpdate.rate_limit"></a>`rate_limit` | `RateLimitSpec \| None` | The new rate limit of the guest's output. An empty limit removes it. |

<a name="ShareOverrides"></a>
### class ShareOverrides

```python
ShareOverrides(*, path: str | None = None)
```

The host side of a shared directory.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="ShareOverrides.path"></a>`path` | `str \| None` | The directory on the host. The guest expects the files that it has open to exist here under the same names. |

<a name="ShareSpec"></a>
### class ShareSpec

```python
ShareSpec(
    *,
    extended_attributes: bool = False,
    path: str,
    read_only: bool = False,
    tag: str | None = None,
)
```

A host directory that the guest can mount over virtio-fs.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="ShareSpec.extended_attributes"></a>`extended_attributes` | `bool` | Whether the guest can use extended attributes, for example for file capabilities or an overlay file system. The guest then sends more requests, which makes writes to many small files slower. |
| <a name="ShareSpec.path"></a>`path` | `str` | The directory on the host. Forks and restored VMs share the same directory, not a copy. |
| <a name="ShareSpec.read_only"></a>`read_only` | `bool` | Whether the guest can only read the files. |
| <a name="ShareSpec.tag"></a>`tag` | `str \| None` | The name by which the guest mounts the directory, as in `mount -t virtiofs share0 /mnt`: at most 36 letters, digits, `-`, `_` and `.`. The default is `share0` for the first share. |

<a name="Sink"></a>
### class Sink

```python
class Sink(Protocol)
```

A file-like object for the output.

<a name="Sink.write"></a>
#### Sink.write()

```python
write(content: bytes) -> Any
```

Writes all of the bytes.

<a name="Snapshot"></a>
### class Snapshot

```python
Snapshot(
    *,
    architecture: str,
    created: datetime,
    disks: list[str] = list(),
    id: str,
    kiln: str,
    memory_size: str,
    parent: str | None = None,
)
```

A completed snapshot.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="Snapshot.architecture"></a>`architecture` | `str` | The architecture of the guest. |
| <a name="Snapshot.created"></a>`created` | `datetime` | The time of creation, in UTC, in the format of RFC 3339. |
| <a name="Snapshot.disks"></a>`disks` | `list[str]` | The IDs of the disks in the snapshot. |
| <a name="Snapshot.id"></a>`id` | `str` | The unique ID of the snapshot. |
| <a name="Snapshot.kiln"></a>`kiln` | `str` | The version of Kiln that wrote the snapshot. |
| <a name="Snapshot.memory_size"></a>`memory_size` | `str` | The length of the guest memory in the snapshot. For a VM with a `memory.max`, it includes the range for more memory, which is a multiple of 2GiB. It can therefore exceed the maximum, but the unused part takes no disk space. |
| <a name="Snapshot.parent"></a>`parent` | `str \| None` | The ID of the parent, if the snapshot is incremental. |

<a name="SnapshotFormats"></a>
### class SnapshotFormats

```python
SnapshotFormats(*, reads: list[int], writes: int)
```

The supported versions of the snapshot format.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="SnapshotFormats.reads"></a>`reads` | `list[int]` | The versions that this Kiln reads. |
| <a name="SnapshotFormats.writes"></a>`writes` | `int` | The version that this Kiln writes. |

<a name="Source"></a>
### class Source

```python
class Source(Protocol)
```

A file-like object for the input.

<a name="Source.read"></a>
#### Source.read()

```python
read(size: int) -> bytes
```

Returns some bytes, or none at the end.

<a name="SpecOverrides"></a>
### class SpecOverrides

```python
SpecOverrides(
    *,
    balloon: BalloonOverrides | None = None,
    boot: BootOverrides = BootOverrides(),
    disks: dict[str, DiskOverrides] = dict(),
    io: IoOverrides = IoOverrides(),
    lifecycle: LifecycleOverrides = LifecycleOverrides(),
    memory: MemoryOverrides = MemoryOverrides(),
    metadata: dict[str, Any] | None = None,
    name: str | None = None,
    networks: dict[str, NetworkOverrides] = dict(),
    pmem: dict[str, PmemOverrides] = dict(),
    rate_limits: dict[str, RateLimitSpec] = dict(),
    serial: SerialOverrides = SerialOverrides(),
    shares: dict[str, ShareOverrides] = dict(),
    vhost_user: dict[str, VhostUserOverrides] = dict(),
    vsock: VsockOverrides | None = None,
)
```

Host resources that differ from those of the saved VM.

The fields are those of the spec whose change is invisible to the guest. Devices are keyed by
ID.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="SpecOverrides.balloon"></a>`balloon` | `BalloonOverrides \| None` | The balloon. |
| <a name="SpecOverrides.boot"></a>`boot` | `BootOverrides` | The boot images for when the VM starts again. |
| <a name="SpecOverrides.disks"></a>`disks` | `dict[str, DiskOverrides]` | The disks, keyed by ID. |
| <a name="SpecOverrides.io"></a>`io` | `IoOverrides` | The I/O threads. |
| <a name="SpecOverrides.lifecycle"></a>`lifecycle` | `LifecycleOverrides` | The reactions to lifecycle events of the VM. |
| <a name="SpecOverrides.memory"></a>`memory` | `MemoryOverrides` | The settings of guest memory. |
| <a name="SpecOverrides.metadata"></a>`metadata` | `dict[str, Any] \| None` | The metadata document, replacing that of the saved VM. |
| <a name="SpecOverrides.name"></a>`name` | `str \| None` | The name of the VM. |
| <a name="SpecOverrides.networks"></a>`networks` | `dict[str, NetworkOverrides]` | The network cards, keyed by ID. |
| <a name="SpecOverrides.pmem"></a>`pmem` | `dict[str, PmemOverrides]` | The pmem devices, keyed by ID. |
| <a name="SpecOverrides.rate_limits"></a>`rate_limits` | `dict[str, RateLimitSpec]` | Shared rate limits, keyed by name. They are added to those of the saved VM, or replace the ones with the same name. An empty limit limits nothing. |
| <a name="SpecOverrides.serial"></a>`serial` | `SerialOverrides` | The serial port. |
| <a name="SpecOverrides.shares"></a>`shares` | `dict[str, ShareOverrides]` | The shared host directories, keyed by tag. |
| <a name="SpecOverrides.vhost_user"></a>`vhost_user` | `dict[str, VhostUserOverrides]` | The vhost-user devices, keyed by ID. |
| <a name="SpecOverrides.vsock"></a>`vsock` | `VsockOverrides \| None` | The vsock device. |

<a name="Stop"></a>
### class Stop

```python
Stop(*, exit_code: int | None = None, problem: Problem | None = None, reason: StopReason)
```

How a VM stopped.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="Stop.exit_code"></a>`exit_code` | `int \| None` | The exit code of the program, if the VM was started from a container image and its program has ended. For a program that a signal terminated, it is 128 plus the number of the signal. |
| <a name="Stop.problem"></a>`problem` | `Problem \| None` | The error, if there was one. |
| <a name="Stop.reason"></a>`reason` | `StopReason` | The reason. |

<a name="StopReason"></a>
### class StopReason

```python
class StopReason(Word)
```

Why a VM stopped.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="StopReason.POWERED_OFF"></a>`POWERED_OFF` | `'powered-off'` | The guest powered off. |
| <a name="StopReason.REBOOTED"></a>`REBOOTED` | `'rebooted'` | The guest rebooted. |
| <a name="StopReason.CRASHED"></a>`CRASHED` | `'crashed'` | The guest crashed. |
| <a name="StopReason.KILLED"></a>`KILLED` | `'killed'` | A client or a signal killed the VM. |
| <a name="StopReason.FAILED"></a>`FAILED` | `'failed'` | Kiln or the host failed. |
| <a name="StopReason.MIGRATED"></a>`MIGRATED` | `'migrated'` | The VM was migrated to another process, which continues to run it. |
| <a name="StopReason.DEADLINE"></a>`DEADLINE` | `'deadline'` | The deadline of the VM passed, and its action is `stop`. |

<a name="TerminalSize"></a>
### class TerminalSize

```python
class TerminalSize(NamedTuple)
```

The size of a terminal in characters.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="TerminalSize.rows"></a>`rows` | `int` | The number of lines. |
| <a name="TerminalSize.columns"></a>`columns` | `int` | The number of characters in a line. |

<a name="TokenCredentials"></a>
### class TokenCredentials

```python
TokenCredentials(*, token: str, host_authority: str | os.PathLike[str] | None = None)
```

The credentials of a client for a gateway that identifies its clients by access tokens.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="TokenCredentials.token"></a>`token` | `str` | The access token, which the client sends as a bearer token (RFC 6750). White space at both ends is ignored, so the content of a file can be used unchanged. |
| <a name="TokenCredentials.host_authority"></a>`host_authority` | `str \| os.PathLike[str] \| None` | The certificates of the authorities that sign the certificate of the gateway. The client then trusts no other authority. Without this file, the client trusts the authorities of the operating system. |

<a name="UpdateVm"></a>
### class UpdateVm

```python
UpdateVm(
    *,
    balloon: BalloonOverrides | None = None,
    cpu: CpuUpdate | None = None,
    disks: dict[str, DiskUpdate] = dict(),
    lifecycle: LifecycleUpdate | None = None,
    memory: MemoryUpdate | None = None,
    metadata: dict[str, Any] | None = None,
    networks: dict[str, NetworkUpdate] = dict(),
    pmem: dict[str, PmemUpdate] = dict(),
    rate_limits: dict[str, RateLimitSpec] = dict(),
    serial: SerialUpdate | None = None,
)
```

Changes to a running VM.

The fields are those of the spec, which has the new values from then on, except the size of a
disk. Absent fields remain unchanged.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="UpdateVm.balloon"></a>`balloon` | `BalloonOverrides \| None` | The balloon. |
| <a name="UpdateVm.cpu"></a>`cpu` | `CpuUpdate \| None` | The vCPUs. |
| <a name="UpdateVm.disks"></a>`disks` | `dict[str, DiskUpdate]` | The disks, keyed by ID. |
| <a name="UpdateVm.lifecycle"></a>`lifecycle` | `LifecycleUpdate \| None` | The reactions to lifecycle events. |
| <a name="UpdateVm.memory"></a>`memory` | `MemoryUpdate \| None` | The memory. |
| <a name="UpdateVm.metadata"></a>`metadata` | `dict[str, Any] \| None` | The new metadata document, which replaces the previous one. The spec must have had `metadata` when the VM was created, which can have been empty. |
| <a name="UpdateVm.networks"></a>`networks` | `dict[str, NetworkUpdate]` | The network cards, keyed by ID. |
| <a name="UpdateVm.pmem"></a>`pmem` | `dict[str, PmemUpdate]` | The pmem devices, keyed by ID. |
| <a name="UpdateVm.rate_limits"></a>`rate_limits` | `dict[str, RateLimitSpec]` | The shared rate limits, keyed by name. |
| <a name="UpdateVm.serial"></a>`serial` | `SerialUpdate \| None` | The serial port. |

<a name="Version"></a>
### class Version

```python
Version(
    *,
    api: str,
    features: list[str],
    launch_id: str | None = None,
    memory_protocol: list[int] = list(),
    snapshot_format: SnapshotFormats,
    version: str,
)
```

The version and the capabilities of a Kiln process.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="Version.api"></a>`api` | `str` | The version of the API. The major number is that in the paths, and the minor number increases with each addition. |
| <a name="Version.features"></a>`features` | `list[str]` | The features that VMs can use on this host. Empty if the host cannot run VMs. |
| <a name="Version.launch_id"></a>`launch_id` | `str \| None` | The ID that the option `--launch-id` gave to this process. A client that starts a process recognises it by this ID. Another process can serve at the same socket instead. |
| <a name="Version.memory_protocol"></a>`memory_protocol` | `list[int]` | The supported versions of the memory server protocol. |
| <a name="Version.snapshot_format"></a>`snapshot_format` | `SnapshotFormats` | The supported versions of the snapshot format. |
| <a name="Version.version"></a>`version` | `str` | The version of Kiln. |

<a name="VhostUserOverrides"></a>
### class VhostUserOverrides

```python
VhostUserOverrides(*, socket: str | None = None)
```

The host side of a vhost-user device.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="VhostUserOverrides.socket"></a>`socket` | `str \| None` | The path of the Unix socket on which the back end listens. The back end must provide the same device as at the time of the snapshot. |

<a name="VhostUserSpec"></a>
### class VhostUserSpec

```python
VhostUserSpec(
    *,
    id: str | None = None,
    mac: str | None = None,
    queue_size: int | None = None,
    queues: int | None = None,
    socket: str,
    type: VhostUserType,
)
```

A virtio device that another process implements, the back end.

Kiln connects to it over the vhost-user protocol. The back end has access to the whole memory of
the guest.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="VhostUserSpec.id"></a>`id` | `str \| None` | The ID of the device. The default is `vhost0` for the first device. |
| <a name="VhostUserSpec.mac"></a>`mac` | `str \| None` | The MAC address of a device of the type `network`. The default is a generated address. |
| <a name="VhostUserSpec.queue_size"></a>`queue_size` | `int \| None` | The maximum number of descriptors in each queue: a power of two from 16 to 1024. |
| <a name="VhostUserSpec.queues"></a>`queues` | `int \| None` | The number of queues, including those that are not for requests. The default is the minimum for the type. Only `block`, `network`, `file-system` and `scsi` support more. A `network` device has two queues for each queue pair. Its control queue, which Kiln serves, is not included. |
| <a name="VhostUserSpec.socket"></a>`socket` | `str` | The path of the Unix socket on which the back end listens. The back end must be running before the VM is created or the device is added, and can be restarted while the VM runs. |
| <a name="VhostUserSpec.type"></a>`type` | `VhostUserType` | The device type. |

<a name="VhostUserType"></a>
### class VhostUserType

```python
class VhostUserType(Word)
```

The type of a virtio device that another process implements.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="VhostUserType.BLOCK"></a>`BLOCK` | `'block'` | A disk, such as one of SPDK or `qemu-storage-daemon`. |
| <a name="VhostUserType.NETWORK"></a>`NETWORK` | `'network'` | A network card, such as one of `passt`, DPDK or Open vSwitch. |
| <a name="VhostUserType.FILE_SYSTEM"></a>`FILE_SYSTEM` | `'file-system'` | A file system, such as one of `virtiofsd`. |
| <a name="VhostUserType.SCSI"></a>`SCSI` | `'scsi'` | A SCSI host bus adapter. |
| <a name="VhostUserType.ENTROPY"></a>`ENTROPY` | `'entropy'` | An entropy source. |
| <a name="VhostUserType.CONSOLE"></a>`CONSOLE` | `'console'` | A console. |
| <a name="VhostUserType.SOUND"></a>`SOUND` | `'sound'` | A sound card. |
| <a name="VhostUserType.I2C"></a>`I2C` | `'i2c'` | An I2C adapter. |
| <a name="VhostUserType.GPIO"></a>`GPIO` | `'gpio'` | A GPIO controller. |

<a name="Vm"></a>
### class Vm

```python
Vm(
    *,
    addresses: dict[str, str] = dict(),
    cpu: VmCpu | None = None,
    deadline: VmDeadline | None = None,
    disks: dict[str, VmDisk] = dict(),
    lost_writes: dict[str, Problem] = dict(),
    memory: VmMemory | None = None,
    name: str,
    panicked: bool = False,
    process: HostProcess,
    spec: VmSpec,
    state: VmState,
    stop: Stop | None = None,
)
```

A VM.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="Vm.addresses"></a>`addresses` | `dict[str, str]` | The addresses at which the host reaches the guest, keyed by the ID of the network card. Only networks created by Kiln have one. The guest itself has a different address. |
| <a name="Vm.cpu"></a>`cpu` | `VmCpu \| None` | The vCPUs of the guest. Absent if the VM is stopped. |
| <a name="Vm.deadline"></a>`deadline` | `VmDeadline \| None` | The deadline of the VM, if it has one. |
| <a name="Vm.disks"></a>`disks` | `dict[str, VmDisk]` | The disks, keyed by ID. |
| <a name="Vm.lost_writes"></a>`lost_writes` | `dict[str, Problem]` | The removed disks whose overlays lack writes that the guest had not flushed, because the host could not write them. Each ID has the error. A disk is no longer included after a device with its ID was added. |
| <a name="Vm.memory"></a>`memory` | `VmMemory \| None` | The memory of the guest. Absent if the VM is stopped. |
| <a name="Vm.name"></a>`name` | `str` | The name of the VM. |
| <a name="Vm.panicked"></a>`panicked` | `bool` | Whether the guest kernel has panicked since its boot. A panicked guest can still run, for example to save a crash dump, or stay halted. False if the VM is stopped, because `stop` then contains the cause. |
| <a name="Vm.process"></a>`process` | `HostProcess` | The process that runs the VM. |
| <a name="Vm.spec"></a>`spec` | `VmSpec` | The spec, with all defaults filled in. |
| <a name="Vm.state"></a>`state` | `VmState` | The state of the VM. |
| <a name="Vm.stop"></a>`stop` | `Stop \| None` | How the VM stopped. Present only if it is stopped. |

<a name="VmCpu"></a>
### class VmCpu

```python
VmCpu(*, count: int)
```

The current state of a guest's vCPUs.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="VmCpu.count"></a>`count` | `int` | The number of vCPUs that the guest may use. It exceeds that in the spec until the guest has released the other vCPUs. |

<a name="VmDeadline"></a>
### class VmDeadline

```python
VmDeadline(*, time_left_ms: int)
```

The current state of the deadline of a VM.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="VmDeadline.time_left_ms"></a>`time_left_ms` | `int` | The remaining time in milliseconds. If it is zero, the deadline has passed, and the VM cannot run until a client extends or removes the deadline. |

<a name="VmDisk"></a>
### class VmDisk

```python
VmDisk(*, size: str)
```

The current state of a disk.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="VmDisk.size"></a>`size` | `str` | The current size of the disk. |

<a name="VmMemory"></a>
### class VmMemory

```python
VmMemory(*, missing: str | None = None, size: str | None = None, state: MemoryState)
```

The current state of a guest's memory.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="VmMemory.missing"></a>`missing` | `str \| None` | The amount of memory that has not been loaded yet, if any. |
| <a name="VmMemory.size"></a>`size` | `str \| None` | The current memory size. It differs from that in the spec until the guest has completed a resize. |
| <a name="VmMemory.state"></a>`state` | `MemoryState` | Whether all memory is present, and what the VM depends on. |

<a name="VmSpec"></a>
### class VmSpec

```python
VmSpec(
    *,
    balloon: BalloonSpec | None = None,
    boot: BootSpec = BootSpec(),
    cpu: CpuSpec = CpuSpec(),
    disks: list[DiskSpec] = list(),
    host_devices: list[HostDeviceSpec] = list(),
    io: IoSpec = IoSpec(),
    lifecycle: LifecycleSpec = LifecycleSpec(),
    memory: MemorySpec = MemorySpec(),
    metadata: dict[str, Any] | None = None,
    name: str | None = None,
    networks: list[NetworkSpec] = list(),
    pmem: list[PmemSpec] = list(),
    rate_limits: dict[str, RateLimitSpec] = dict(),
    serial: SerialSpec = SerialSpec(),
    shares: list[ShareSpec] = list(),
    vhost_user: list[VhostUserSpec] = list(),
    vsock: VsockSpec | None = None,
)
```

The description of a virtual machine.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="VmSpec.balloon"></a>`balloon` | `BalloonSpec \| None` | The balloon, through which the guest returns memory to the host. Without it, the guest returns none. |
| <a name="VmSpec.boot"></a>`boot` | `BootSpec` | The boot images and the kernel command line. |
| <a name="VmSpec.cpu"></a>`cpu` | `CpuSpec` | The vCPUs. |
| <a name="VmSpec.disks"></a>`disks` | `list[DiskSpec]` | The disks. The first is `/dev/vda` in Linux. |
| <a name="VmSpec.host_devices"></a>`host_devices` | `list[HostDeviceSpec]` | The PCI devices of the host that the guest uses with its own drivers. |
| <a name="VmSpec.io"></a>`io` | `IoSpec` | The I/O threads. |
| <a name="VmSpec.lifecycle"></a>`lifecycle` | `LifecycleSpec` | The reactions to lifecycle events of the VM. |
| <a name="VmSpec.memory"></a>`memory` | `MemorySpec` | The memory. |
| <a name="VmSpec.metadata"></a>`metadata` | `dict[str, Any] \| None` | The document that the guest can read over HTTP at 169.254.169.254: any JSON object of at most 64 KiB. It can be empty, and be set while the VM runs. Without this, Kiln serves nothing at that address. |
| <a name="VmSpec.name"></a>`name` | `str \| None` | The name of the VM: at most 63 letters, digits, `-`, `_` and `.`. The default is a generated name. |
| <a name="VmSpec.networks"></a>`networks` | `list[NetworkSpec]` | The network cards. |
| <a name="VmSpec.pmem"></a>`pmem` | `list[PmemSpec]` | The images that the guest accesses as persistent memory, over virtio-pmem. |
| <a name="VmSpec.rate_limits"></a>`rate_limits` | `dict[str, RateLimitSpec]` | Shared rate limits, keyed by the name that devices give in `rate_limit_group`. |
| <a name="VmSpec.serial"></a>`serial` | `SerialSpec` | The serial port, which is the console. |
| <a name="VmSpec.shares"></a>`shares` | `list[ShareSpec]` | The shared host directories, which the guest mounts over virtio-fs. |
| <a name="VmSpec.vhost_user"></a>`vhost_user` | `list[VhostUserSpec]` | The virtio devices that other processes implement, over the vhost-user protocol. |
| <a name="VmSpec.vsock"></a>`vsock` | `VsockSpec \| None` | The vsock device, for connections between the guest and programs on the host. |

<a name="VmState"></a>
### class VmState

```python
class VmState(Word)
```

The state of a VM.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="VmState.CREATED"></a>`CREATED` | `'created'` | The VM has not run yet. |
| <a name="VmState.RUNNING"></a>`RUNNING` | `'running'` | The VM is running. |
| <a name="VmState.PAUSED"></a>`PAUSED` | `'paused'` | The VM is paused and can be resumed. |
| <a name="VmState.STOPPED"></a>`STOPPED` | `'stopped'` | The VM has stopped. |

<a name="VsockOverrides"></a>
### class VsockOverrides

```python
VsockOverrides(
    *,
    cid: int | None = None,
    host_ports: dict[int, str] | None = None,
    socket: str | None = None,
)
```

The changed host side of the vsock device.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="VsockOverrides.cid"></a>`cid` | `int \| None` | The CID of the guest. The guest is notified of the change. |
| <a name="VsockOverrides.host_ports"></a>`host_ports` | `dict[int, str] \| None` | The host sockets that the guest can connect to, keyed by port, replacing all previous ones. |
| <a name="VsockOverrides.socket"></a>`socket` | `str \| None` | The path of the Unix socket for connections to the guest. |

<a name="VsockSpec"></a>
### class VsockSpec

```python
VsockSpec(*, cid: int = 3, host_ports: dict[int, str] = dict(), socket: str | None = None)
```

A vsock device, for connections between the guest and programs on the host.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="VsockSpec.cid"></a>`cid` | `int` | The CID of the guest. |
| <a name="VsockSpec.host_ports"></a>`host_ports` | `dict[int, str]` | The host sockets that the guest can connect to, keyed by port. |
| <a name="VsockSpec.socket"></a>`socket` | `str \| None` | The path of the Unix socket for connections to the guest, which Kiln creates. |

<a name="WorkingSet"></a>
### class WorkingSet

```python
WorkingSet(*, read_size: str, snapshot: str, written_size: str)
```

The memory that a VM has used since it was restored.

| Attribute | Type or value | Description |
|---|---|---|
| <a name="WorkingSet.read_size"></a>`read_size` | `str` | The amount of memory that was only read. |
| <a name="WorkingSet.snapshot"></a>`snapshot` | `str` | The `id` of the snapshot that the VM was restored from. |
| <a name="WorkingSet.written_size"></a>`written_size` | `str` | The amount of memory that was written. |
