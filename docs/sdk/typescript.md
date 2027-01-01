<!-- Written by sdk/typescript/reference. Do not edit. -->

# TypeScript SDK reference

All public classes, interfaces and functions of the [TypeScript SDK](../../sdk/typescript/README.md).
The [guide](README.md) shows the main tasks.

Runs virtual machines with Kiln.

Each VM has a `kiln` process of its own, which serves an API on a Unix socket. [launch](#launch) starts
a process, and a [Client](#client) connects to an existing one:

```ts
import { Agent, launch } from "kiln-vmm";

await using vmm = await launch("/run/web.sock");
await vmm.run({
  name: "web",
  boot: { kernel: "/images/vmlinux" },
  memory: { size: "512MiB" },
  disks: [{ path: "/images/web.ext4" }],
  vsock: { socket: "/run/web.vsock" },
});
// The guest runs kiln-agent.
const { stdout } = await new Agent("/run/web.vsock").run(["uname", "-r"]);
```

[Client.remote](#remote) connects to a VM on another host, which `kiln expose` serves over TLS.

Documents such as a [VmSpec](#vmspec) have the field names of the API and of spec files.

## Index


**Classes**

- [`AccessDeniedError`](#accessdeniederror)
- [`Agent`](#agent): [`connect()`](#connect), [`copyIn()`](#copyin), [`copyOut()`](#copyout), [`run()`](#run), [`start()`](#start), [`waitUntilReady()`](#waituntilready), [`writeFile()`](#writefile)
- [`AgentError`](#agenterror)
- [`AgentTooOldError`](#agenttooolderror)
- [`BackEndError`](#backenderror)
- [`Client`](#client): [`addDisk()`](#adddisk), [`addHostDevice()`](#addhostdevice), [`addNetwork()`](#addnetwork), [`addPmem()`](#addpmem), [`addShare()`](#addshare), [`addVhostUser()`](#addvhostuser), [`agent()`](#agent-1), [`balloon()`](#balloon), [`connectToGuest()`](#connecttoguest), [`console()`](#console), [`create()`](#create), [`createDump()`](#createdump), [`debugger()`](#debugger), [`delete()`](#delete), [`events()`](#events), [`fork()`](#fork), [`mergeUnlistedLayers()`](#mergeunlistedlayers), [`metrics()`](#metrics), [`migrate()`](#migrate), [`pause()`](#pause), [`reclaimMemory()`](#reclaimmemory), [`recordWorkingSet()`](#recordworkingset), [`removeDisk()`](#removedisk), [`removeHostDevice()`](#removehostdevice), [`removeNetwork()`](#removenetwork), [`removePmem()`](#removepmem), [`removeShare()`](#removeshare), [`removeVhostUser()`](#removevhostuser), [`restore()`](#restore), [`resume()`](#resume), [`run()`](#run-1), [`shutdown()`](#shutdown), [`snapshot()`](#snapshot), [`start()`](#start-1), [`stop()`](#stop), [`streamSnapshot()`](#streamsnapshot), [`update()`](#update), [`useMergedLayer()`](#usemergedlayer), [`version()`](#version), [`vm()`](#vm), [`vms()`](#vms), [`wait()`](#wait), [`withSocket()`](#withsocket), [`withTraceContext()`](#withtracecontext), [`remote()`](#remote)
- [`Command`](#command): [`[asyncDispose]()`](#asyncdispose), [`close()`](#close), [`kill()`](#kill), [`resize()`](#resize), [`wait()`](#wait-1)
- [`CommandError`](#commanderror)
- [`ConnectionLostError`](#connectionlosterror)
- [`CopyTooLargeError`](#copytoolargeerror)
- [`DiskServerError`](#diskservererror)
- [`GuestConnection`](#guestconnection)
- [`GuestConnectionResetError`](#guestconnectionreseterror)
- [`GuestFileNotFoundError`](#guestfilenotfounderror)
- [`GuestPermissionError`](#guestpermissionerror)
- [`InvalidResponseError`](#invalidresponseerror)
- [`KilnError`](#kilnerror)
- [`LaunchError`](#launcherror)
- [`NotConnectedError`](#notconnectederror)
- [`NotPossibleRemotelyError`](#notpossibleremotelyerror)
- [`OutputTooLargeError`](#outputtoolargeerror)
- [`PortClosedError`](#portclosederror)
- [`ProblemError`](#problemerror)
- [`Process`](#process): [`[asyncDispose]()`](#asyncdispose-1), [`kill()`](#kill-1)

**Interfaces**

- [`AgentOptions`](#agentoptions)
- [`BalloonOverrides`](#balloonoverrides)
- [`BalloonSpec`](#balloonspec)
- [`BalloonStatus`](#balloonstatus)
- [`BootOverrides`](#bootoverrides)
- [`BootSpec`](#bootspec)
- [`Child`](#child)
- [`ClientOptions`](#clientoptions)
- [`CommandEnding`](#commandending)
- [`CommandResult`](#commandresult)
- [`CopyOutOptions`](#copyoutoptions)
- [`CpuProfile`](#cpuprofile)
- [`CpuSignature`](#cpusignature)
- [`CpuSpec`](#cpuspec)
- [`CpuUpdate`](#cpuupdate)
- [`CreateOptions`](#createoptions)
- [`Credentials`](#credentials)
- [`DeadlineSpec`](#deadlinespec)
- [`DiskOverrides`](#diskoverrides)
- [`DiskServerSpec`](#diskserverspec)
- [`DiskSpec`](#diskspec)
- [`DiskUpdate`](#diskupdate)
- [`Dump`](#dump)
- [`EventsOptions`](#eventsoptions)
- [`ForkedChild`](#forkedchild)
- [`ForkOptions`](#forkoptions)
- [`Forks`](#forks)
- [`GuestMemoryUse`](#guestmemoryuse)
- [`HostDeviceSpec`](#hostdevicespec)
- [`HostProcess`](#hostprocess)
- [`IoOverrides`](#iooverrides)
- [`IoSpec`](#iospec)
- [`Jail`](#jail)
- [`LaunchOptions`](#launchoptions)
- [`LayerCounts`](#layercounts)
- [`LayerServerSpec`](#layerserverspec)
- [`LifecycleOverrides`](#lifecycleoverrides)
- [`LifecycleSpec`](#lifecyclespec)
- [`LifecycleUpdate`](#lifecycleupdate)
- [`MemoryOverrides`](#memoryoverrides)
- [`MemorySpec`](#memoryspec)
- [`MemoryUpdate`](#memoryupdate)
- [`MigrationOptions`](#migrationoptions)
- [`NetworkOverrides`](#networkoverrides)
- [`NetworkSpec`](#networkspec)
- [`NetworkUpdate`](#networkupdate)
- [`NewAutomaticNetwork`](#newautomaticnetwork)
- [`PmemOverrides`](#pmemoverrides)
- [`PmemSpec`](#pmemspec)
- [`PmemUpdate`](#pmemupdate)
- [`Problem`](#problem)
- [`RateLimitSpec`](#ratelimitspec)
- [`ReceiveVm`](#receivevm)
- [`RequestOptions`](#requestoptions)
- [`RestoreOptions`](#restoreoptions)
- [`RunOptions`](#runoptions)
- [`SerialOverrides`](#serialoverrides)
- [`SerialSpec`](#serialspec)
- [`SerialUpdate`](#serialupdate)
- [`ShareOverrides`](#shareoverrides)
- [`ShareSpec`](#sharespec)
- [`Snapshot`](#snapshot-1)
- [`SnapshotFormats`](#snapshotformats)
- [`SnapshotOptions`](#snapshotoptions)
- [`SpecOverrides`](#specoverrides)
- [`StartOptions`](#startoptions)
- [`Stop`](#stop-1)
- [`TerminalSize`](#terminalsize)
- [`TokenCredentials`](#tokencredentials)
- [`UpdateVm`](#updatevm)
- [`Version`](#version-1)
- [`VhostUserOverrides`](#vhostuseroverrides)
- [`VhostUserSpec`](#vhostuserspec)
- [`Vm`](#vm-1)
- [`VmCpu`](#vmcpu)
- [`VmDeadline`](#vmdeadline)
- [`VmDisk`](#vmdisk)
- [`VmMemory`](#vmmemory)
- [`VmSpec`](#vmspec)
- [`VsockOverrides`](#vsockoverrides)
- [`VsockSpec`](#vsockspec)
- [`WorkingSet`](#workingset)
- [`WriteFileOptions`](#writefileoptions)

**Type Aliases**

- [`ChildNetwork`](#childnetwork)
- [`CpuArchitecture`](#cpuarchitecture)
- [`CpuLevel`](#cpulevel)
- [`CpuVendor`](#cpuvendor)
- [`DeadlineAction`](#deadlineaction)
- [`DiskFormat`](#diskformat)
- [`ErrorCode`](#errorcode)
- [`Event`](#event)
- [`HugePages`](#hugepages)
- [`MemoryLoad`](#memoryload)
- [`MemoryState`](#memorystate)
- [`NetworkBackend`](#networkbackend)
- [`OnDiskTimeout`](#ondisktimeout)
- [`OnPanic`](#onpanic)
- [`OnReboot`](#onreboot)
- [`OnStop`](#onstop)
- [`Overlay`](#overlay)
- [`SavedClock`](#savedclock)
- [`SerialOutput`](#serialoutput)
- [`StopReason`](#stopreason)
- [`VhostUserType`](#vhostusertype)
- [`VmState`](#vmstate)

**Variables**

- [`ErrorCode`](#errorcode-1)

**Functions**

- [`connectToGuest()`](#connecttoguest-1)
- [`launch()`](#launch)
- [`launchInJail()`](#launchinjail)
- [`parseSize()`](#parsesize)
- [`pathInJail()`](#pathinjail)

## Classes

### AccessDeniedError

The server of a remote VM refused the access token or the certificate of the client.

#### Extends

- [`KilnError`](#kilnerror)

***

### Agent

A client of the program `kiln-agent` in a guest, which the guest must start itself.

The guest is not trusted. Its responses can have any content, but they are never written to a path
that the caller did not specify.

#### Constructors

##### Constructor

> **new Agent**(`vsock`, `options?`): [`Agent`](#agent)

Creates a client for the agent of the guest with a socket in `VsockSpec.socket`. This does not
connect yet. For a VM on another host, use `Client.agent`.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `vsock` | `string` |
| `options?` | [`AgentOptions`](#agentoptions) |

###### Returns

[`Agent`](#agent)

#### Properties

| Property | Modifier | Type | Description |
| ------ | ------ | ------ | ------ |
| <a id="property-vsock"></a> `vsock` | `readonly` | `string` \| `undefined` | The socket in `VsockSpec.socket` of the VM, or `undefined` if the agent is reached over the API. |

#### Methods

##### connect()

> **connect**(`port`, `options?`): `Promise`\<[`GuestConnection`](#guestconnection)\>

Connects to a TCP port on the loopback address of the guest, and returns a `Duplex` stream.

The guest needs no network card, but its loopback interface must be up. This waits until the agent
is ready and a program listens on the port, up to the time limit [AgentOptions.patienceMs](#property-patiencems). It
then rejects with a [PortClosedError](#portclosederror). It rejects with an [AgentTooOldError](#agenttooolderror) if the
agent does not support connections. The signal does not apply to the established connection.

```ts
const connection = await agent.connect(8080);
const request = http.request({ createConnection: () => connection, path: "/" });
```

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `port` | `number` |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<[`GuestConnection`](#guestconnection)\>

##### copyIn()

> **copyIn**(`source`, `target`, `options?`): `Promise`\<`void`\>

Copies a file or a directory tree into the guest.

If `target` is an existing directory, the copy is created in it, as with `cp`. Links in a directory
are copied as links. After an error, a part of the copy may exist.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `source` | `string` |
| `target` | `string` |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<`void`\>

##### copyOut()

> **copyOut**(`source`, `target`, `options?`): `Promise`\<`void`\>

Copies a file or a directory tree from the guest.

If `target` is an existing directory, the copy is created in it, as with `cp`. After an error, a
part of the copy may exist.

The guest determines the amount of data, up to the size [CopyOutOptions.maxSize](#property-maxsize). Links in a
directory are copied as links, whose targets can be any path. This method itself does not follow
them.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `source` | `string` |
| `target` | `string` |
| `options?` | [`CopyOutOptions`](#copyoutoptions) |

###### Returns

`Promise`\<`void`\>

##### run()

###### Call Signature

> **run**(`command`, `options`): `Promise`\<[`CommandResult`](#commandresult)\<`Buffer`\<`ArrayBufferLike`\>\>\>

Runs a command in the guest until it has ended, and returns its output.

The command is a program and its arguments. The program is a path, or a name to look up in
`PATH`. Pipes and variables require a shell: `["sh", "-c", "ls | wc -l"]`. An abort kills the
command. The output is kept in memory, up to the size [RunOptions.maxOutput](#property-maxoutput). Use
[start](#start) for larger output.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `command` | readonly `string`[] |
| `options` | [`RunOptions`](#runoptions) & `object` |

###### Returns

`Promise`\<[`CommandResult`](#commandresult)\<`Buffer`\<`ArrayBufferLike`\>\>\>

###### Call Signature

> **run**(`command`, `options?`): `Promise`\<[`CommandResult`](#commandresult)\<`string`\>\>

Runs a command in the guest until it has ended, and returns its output.

The command is a program and its arguments. The program is a path, or a name to look up in
`PATH`. Pipes and variables require a shell: `["sh", "-c", "ls | wc -l"]`. An abort kills the
command. The output is kept in memory, up to the size [RunOptions.maxOutput](#property-maxoutput). Use
[start](#start) for larger output.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `command` | readonly `string`[] |
| `options?` | [`RunOptions`](#runoptions) & `object` |

###### Returns

`Promise`\<[`CommandResult`](#commandresult)\<`string`\>\>

##### start()

> **start**(`command`, `options?`): `Promise`\<[`Command`](#command)\>

Starts a command in the guest, and returns without waiting for its end.

[Command.wait](#wait-1) rejects if the program does not exist. An abort kills the command.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `command` | readonly `string`[] |
| `options?` | [`StartOptions`](#startoptions) |

###### Returns

`Promise`\<[`Command`](#command)\>

##### waitUntilReady()

> **waitUntilReady**(`options?`): `Promise`\<`void`\>

Waits until the agent accepts connections.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<`void`\>

##### writeFile()

> **writeFile**(`path`, `content`, `options?`): `Promise`\<`void`\>

Writes a file in the guest.

Text is written in UTF-8. An existing file is replaced. The directory must exist. After an error, a
part of the file may exist. To read a file, [run](#run) `cat`.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `path` | `string` |
| `content` | `string` \| `Uint8Array`\<`ArrayBufferLike`\> |
| `options?` | [`WriteFileOptions`](#writefileoptions) |

###### Returns

`Promise`\<`void`\>

***

### AgentError

The agent in a guest refused a request, or its response is invalid.

#### Extends

- [`KilnError`](#kilnerror)

#### Extended by

- [`AgentTooOldError`](#agenttooolderror)
- [`CopyTooLargeError`](#copytoolargeerror)
- [`GuestConnectionResetError`](#guestconnectionreseterror)
- [`GuestFileNotFoundError`](#guestfilenotfounderror)
- [`GuestPermissionError`](#guestpermissionerror)
- [`OutputTooLargeError`](#outputtoolargeerror)

***

### AgentTooOldError

The agent in the guest is from a release without this operation. Replace the program `kiln-agent` in
the image of the guest.

#### Extends

- [`AgentError`](#agenterror)

***

### BackEndError

The back end of a new vhost-user device does not accept connections.

#### Extends

- [`KilnError`](#kilnerror)

***

### Client

A client of a Kiln process on this host or on another one.

Each request uses its own connection, so a client does not need to be closed, and requests can run
concurrently. [launch](#launch) starts a process, and [Client.remote](#remote) connects to another host.
The socket of a VM that `kiln run --detach` has created is `$XDG_RUNTIME_DIR/kiln/NAME/api.sock` or
`/run/kiln/NAME/api.sock`.

The path of the socket may contain a symbolic link only if root or the current user controls the
link. Otherwise requests fail with a [NotConnectedError](#notconnectederror). Node.js cannot report the user of the
process at the socket. A program that controls the VMs of other users as root should use the SDK for
another language, which checks that the process belongs to the owner of the socket.

#### Extended by

- [`Process`](#process)

#### Constructors

##### Constructor

> **new Client**(`socket`, `options?`): [`Client`](#client)

Creates a client for a process on this host. This does not connect yet.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `socket` | `string` |
| `options?` | [`ClientOptions`](#clientoptions) |

###### Returns

[`Client`](#client)

#### Accessors

##### socket

###### Get Signature

> **get** **socket**(): `string` \| `undefined`

The path of the socket, or `undefined` if the VM is on another host.

###### Returns

`string` \| `undefined`

#### Methods

##### addDisk()

> **addDisk**(`name`, `disk`, `options?`): `Promise`\<[`Vm`](#vm-1)\>

Adds a disk to a running VM, and returns the VM. The guest detects the disk without a rescan.

```ts
await client.addDisk("web", { id: "data", path: "/images/data.img" });
```

The spec of the VM requires `lifecycle.hotplug`. This method opens the image, and creates the
overlay if it does not exist. If the disk has a disk server, this method connects to it, and
waits for its answer. A disk without an ID gets the first free one, such as `disk1`.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `disk` | [`DiskSpec`](#diskspec) |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<[`Vm`](#vm-1)\>

##### addHostDevice()

> **addHostDevice**(`name`, `hostDevice`, `options?`): `Promise`\<[`Vm`](#vm-1)\>

Adds a PCI device of the host to a running VM, and returns the VM.

The guest detects the device without a rescan. The device must be bound to `vfio-pci`, and the
spec of the VM requires `lifecycle.hotplug`. A device without an ID gets the first free one, such
as `host0`.

The first such device pins the whole memory of the guest, so the call takes longer for a larger
VM.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `hostDevice` | [`HostDeviceSpec`](#hostdevicespec) |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<[`Vm`](#vm-1)\>

##### addNetwork()

> **addNetwork**(`name`, `network`, `options?`): `Promise`\<[`Vm`](#vm-1)\>

Adds a network card to a running VM, and returns the VM.

The guest detects the card without a rescan, but has to configure its address itself. The spec of
the VM requires `lifecycle.hotplug`. A card without an ID gets the first free one, such as `net1`.

The `backend` is the device, as for a child of a [fork](#fork). By default, it is the `tap` of the
network card, or a new network if the backend in its spec is `automatic` or `user`.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `network` | [`NetworkSpec`](#networkspec) |
| `options?` | [`RequestOptions`](#requestoptions) & `object` |

###### Returns

`Promise`\<[`Vm`](#vm-1)\>

##### addPmem()

> **addPmem**(`name`, `pmem`, `options?`): `Promise`\<[`Vm`](#vm-1)\>

Adds a pmem device to a running VM, and returns the VM.

The guest detects the device without a rescan, and has to mount its file system itself. The spec
of the VM requires `lifecycle.hotplug`. A device without an ID gets the first free one, such as
`pmem0`.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `pmem` | [`PmemSpec`](#pmemspec) |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<[`Vm`](#vm-1)\>

##### addShare()

> **addShare**(`name`, `share`, `options?`): `Promise`\<[`Vm`](#vm-1)\>

Adds a shared directory to a running VM, and returns the VM.

The guest detects the device without a rescan, and has to mount the directory by its tag. The
spec of the VM requires `lifecycle.hotplug`. A share without a tag gets the first free one, such
as `share0`.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `share` | [`ShareSpec`](#sharespec) |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<[`Vm`](#vm-1)\>

##### addVhostUser()

> **addVhostUser**(`name`, `given`, `options?`): `Promise`\<[`Vm`](#vm-1)\>

Adds a device that another process implements to a running VM, and returns the VM.

The guest detects the device without a rescan. The back end must already listen at the socket.
The spec of the VM requires `lifecycle.hotplug` and `memory.shared`. A device without an ID gets
the first free one, such as `vhost0`.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `given` | [`VhostUserSpec`](#vhostuserspec) |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<[`Vm`](#vm-1)\>

##### agent()

> **agent**(`name`, `options?`): [`Agent`](#agent)

Returns a client of the agent in a guest, which can be on another host. It does not connect yet.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `options?` | [`AgentOptions`](#agentoptions) |

###### Returns

[`Agent`](#agent)

##### balloon()

> **balloon**(`name`, `options?`): `Promise`\<[`BalloonStatus`](#balloonstatus)\>

Returns the state of a VM's balloon, and the memory statistics of a running guest.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<[`BalloonStatus`](#balloonstatus)\>

##### connectToGuest()

> **connectToGuest**(`name`, `port`, `options?`): `Promise`\<`Socket`\>

Connects to a vsock port of a guest, like the function [connectToGuest](#connecttoguest).

The VM can be on another host, because the connection uses the API instead of the vsock socket.
The time limit of the client does not apply.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `port` | `number` |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<`Socket`\>

##### console()

> **console**(`name`, `options?`): `Promise`\<`Socket`\>

Connects to the console of a VM.

The connection receives the output of the guest from now on, and sends input to the guest. It ends
when the VM stops.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<`Socket`\>

##### create()

> **create**(`spec`, `options?`): `Promise`\<[`Vm`](#vm-1)\>

Creates a VM without starting it. A Kiln process has at most one VM.

A path such as `/dev/fd/5`, which is also valid as the `tap` of a network card, refers to file
descriptor 5 of this process. Kiln receives the open file, so it does not need permission to open
it. A layer of a disk can also be a file in an open directory, such as `/dev/fd/5/base.layer`.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `spec` | [`VmSpec`](#vmspec) |
| `options?` | [`CreateOptions`](#createoptions) |

###### Returns

`Promise`\<[`Vm`](#vm-1)\>

##### createDump()

> **createDump**(`name`, `path`, `options?`): `Promise`\<[`Dump`](#dump)\>

Writes a crash dump of a VM to a new file.

The dump is an ELF core file with the memory of the guest and the registers of its vCPUs. Debuggers
such as `crash` and `drgn` can read it. The guest continues to run while its memory is copied, except
for a short pause.

The file is always on the host of this program. A VM on another host is paused until all data has
arrived. No file remains after a failure or an abort. The dump contains all secrets in the memory of
the guest, so only this user can read it.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `path` | `string` |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<[`Dump`](#dump)\>

##### debugger()

> **debugger**(`name`, `options?`): `Promise`\<`Socket`\>

Attaches a debugger to the kernel of a guest.

The connection carries the remote protocol of GDB, which
https://github.com/konradasb/kiln/blob/main/docs/debugging.md describes. The VM is paused until
the debugger continues it. After the end of the connection, the guest continues, unless the VM
was paused before. The signal and the time limit of the client apply only until the promise is
fulfilled.

If the VM already has a debugger, the promise is rejected with a [ProblemError](#problemerror) whose code
is [ErrorCode.DebuggerAttached](#property-debuggerattached).

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<`Socket`\>

##### delete()

> **delete**(`name`, `options?`): `Promise`\<`void`\>

Kills and removes a VM. Its process then exits.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<`void`\>

##### events()

> **events**(`name`, `options?`): `AsyncGenerator`\<[`Event`](#event), `void`, `void`\>

Returns the events of a VM: first those in the past, and then new ones as they occur.

The `timeoutMs` of the client does not apply.

If the server or a gateway closes the connection, the iteration connects again, and continues
after the last event. It ends when the VM is deleted or its process ends. It fails after five
failed attempts to connect within a few seconds, or at once if another attempt cannot succeed.

A gateway on another host may close each connection, or refuse it, once the VM has no process. If
all five attempts fail and the last one fails in this way, the iteration ends without an error.

A server with too many event streams refuses another one with [ErrorCode.HostExhausted](#property-hostexhausted). The
first request is then repeated up to four times within two seconds. All its other errors are
thrown at once.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `options?` | [`EventsOptions`](#eventsoptions) |

###### Returns

`AsyncGenerator`\<[`Event`](#event), `void`, `void`\>

##### fork()

> **fork**(`name`, `children`, `options?`): `Promise`\<[`Forks`](#forks)\>

Creates clones of a VM, each in its own process, from its current memory and disks.

The VM is paused for some milliseconds. Its spec requires `lifecycle.forkable`, and an overlay for
each writable disk:

```ts
const { children } = await client.fork("web", [
  { name: "web-1", socket: "/run/web-1.sock", vsock: "/run/web-1.vsock" },
  { name: "web-2", socket: "/run/web-2.sock", vsock: "/run/web-2.vsock" },
]);
```

After an error or an abort, all children are killed and their files are removed. If the host cannot
create some of the children, the others exist, and [ForkedChild.error](#property-error) contains the reason.

A request can contain 253 open files, which is enough for 60 children with two sockets and one
overlay each. For more children, pause the VM and fork it several times.

If the parent has an `automatic` or `user` network, each child needs another one. With
`{ create: true }` in [Child.networks](#property-networks), this method creates it.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `children` | readonly [`Child`](#child)[] |
| `options?` | [`ForkOptions`](#forkoptions) |

###### Returns

`Promise`\<[`Forks`](#forks)\>

##### mergeUnlistedLayers()

> **mergeUnlistedLayers**(`name`, `disk`, `merged`, `options?`): `Promise`\<[`LayerCounts`](#layercounts)\>

Merges the layers of a disk that its spec does not contain into a new file, and returns the
numbers of the layers.

They are former temporary overlays, which have no path, or come from a snapshot below a
temporary overlay. The spec of the VM requires `lifecycle.forkable`. The guest is paused
briefly at the start, and runs during the merge.

If the spec contains no layers, [useMergedLayer](#usemergedlayer) can replace the layers with this file.
Otherwise, merge the file with the layers in the spec first. The command `kiln disk merge --vm`
performs all steps.

Only this user can read the file. No file remains after a failure or an abort, or if the disk
has no such layers.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `disk` | `string` |
| `merged` | `string` |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<[`LayerCounts`](#layercounts)\>

##### metrics()

> **metrics**(`options?`): `Promise`\<`string`\>

Returns the metrics of the VMs, in the text format of Prometheus.

https://github.com/konradasb/kiln/blob/main/docs/metrics.md describes each of them.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<`string`\>

##### migrate()

> **migrate**(`name`, `destination`, `options?`): `Promise`\<[`Vm`](#vm-1)\>

Migrates a VM to the process of another client, which must have no VM yet. Returns the stopped VM.

The guest runs while its memory is copied, except for a short pause at the end. On success, the VM
runs at the destination, and this process has a stopped VM with the reason `migrated`:

```ts
const destination = await Client.remote("10.0.0.3:7443", credentials);
await source.migrate("web", destination);
await source.delete("web");
```

The destination can be on another host, but the VM must be on this one. All disks must be on
storage that both hosts share, except the contents of each `temporary_overlay` and of the overlays
in `copyOverlays`, which are copied. For a destination on another host, all data passes through
this process, which must exist until the end.

The `signal` cancels the migration. After the source has released the VM, a cancellation is too
late: the result is then that of the migration, and arrives within 15 seconds. Without a
response, the code of the error is `ErrorCode.MigrationOutcomeUnknown`, and its `cause` is the
reason of the signal.

After an error, the guest continues to run at the source, except after this code or a
[ConnectionLostError](#connectionlosterror). The guest may then run at the destination.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `destination` | [`Client`](#client) |
| `options?` | [`MigrationOptions`](#migrationoptions) |

###### Returns

`Promise`\<[`Vm`](#vm-1)\>

##### pause()

> **pause**(`name`, `options?`): `Promise`\<[`Vm`](#vm-1)\>

Pauses a running VM. Its devices complete outstanding requests.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<[`Vm`](#vm-1)\>

##### reclaimMemory()

> **reclaimMemory**(`name`, `options?`): `Promise`\<`string`\>

Reclaims all free memory of a guest, for example before a snapshot or a fork.

Returns the amount of host memory that was freed, such as `412MiB`. It is `0B` if the driver of
the guest has no free page hinting. The guest must be running and have a balloon.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<`string`\>

##### recordWorkingSet()

> **recordWorkingSet**(`name`, `directory`, `options?`): `Promise`\<[`WorkingSet`](#workingset)\>

Records the memory that a VM has accessed since it was restored from a snapshot.

It adds this working set to the snapshot in the directory, which reduces the startup time of later
restores. The VM continues to run. One recording is sufficient. Use a VM that was restored and has
just performed the typical first operations of later VMs.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `directory` | `string` |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<[`WorkingSet`](#workingset)\>

##### removeDisk()

> **removeDisk**(`name`, `id`, `options?`): `Promise`\<`void`\>

Requests the guest to release the disk with this ID, and waits until it has done so.

Unmount the file systems of the disk in the guest first. A guest that is still booting may miss
the request, so pass a `signal` with a time limit. The request stays in effect after that, and
another call notifies the guest again. The `timeoutMs` of the client applies to each request.

If the host could not write the last writes of the guest to the overlay of the disk, the promise
is rejected with a [ProblemError](#problemerror) whose code is [ErrorCode.HostExhausted](#property-hostexhausted). The guest
has released the disk in this case.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `id` | `string` |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<`void`\>

##### removeHostDevice()

> **removeHostDevice**(`name`, `id`, `options?`): `Promise`\<`void`\>

Requests the guest to release a PCI device of the host, and waits like [removeDisk](#removedisk). The
host can use the device again afterwards.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `id` | `string` |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<`void`\>

##### removeNetwork()

> **removeNetwork**(`name`, `id`, `options?`): `Promise`\<`void`\>

Requests the guest to release a network card, and waits like [removeDisk](#removedisk).

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `id` | `string` |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<`void`\>

##### removePmem()

> **removePmem**(`name`, `id`, `options?`): `Promise`\<`void`\>

Requests the guest to release a pmem device, and waits like [removeDisk](#removedisk). Unmount its file
system in the guest first. The image on the host remains.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `id` | `string` |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<`void`\>

##### removeShare()

> **removeShare**(`name`, `tag`, `options?`): `Promise`\<`void`\>

Requests the guest to release the shared directory with this tag, and waits like
[removeDisk](#removedisk). Unmount the directory in the guest first. The files on the host remain.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `tag` | `string` |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<`void`\>

##### removeVhostUser()

> **removeVhostUser**(`name`, `id`, `options?`): `Promise`\<`void`\>

Requests the guest to release a vhost-user device, and waits like [removeDisk](#removedisk). Kiln closes
the connection to the back end after the removal.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `id` | `string` |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<`void`\>

##### restore()

> **restore**(`directory`, `options?`): `Promise`\<[`Vm`](#vm-1)\>

Restores a VM from the snapshot in a directory, in the process of this client.

The VM has the name and the paths of the saved VM, except for the overrides. A snapshot can be
restored any number of times, if each VM has its own overlays, networks and sockets.

The path can also be that of a file or named pipe with a stream of [streamSnapshot](#streamsnapshot).
`/dev/fd/N` is an open directory or file of this process. A stream must be a full snapshot in which each
disk has a temporary overlay. It is read to its end before the VM exists.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `directory` | `string` |
| `options?` | [`RestoreOptions`](#restoreoptions) |

###### Returns

`Promise`\<[`Vm`](#vm-1)\>

##### resume()

> **resume**(`name`, `options?`): `Promise`\<[`Vm`](#vm-1)\>

Resumes a paused VM.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<[`Vm`](#vm-1)\>

##### run()

> **run**(`spec`, `options?`): `Promise`\<[`Vm`](#vm-1)\>

Creates a VM and starts it.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `spec` | [`VmSpec`](#vmspec) |
| `options?` | [`CreateOptions`](#createoptions) |

###### Returns

`Promise`\<[`Vm`](#vm-1)\>

##### shutdown()

> **shutdown**(`name`, `options?`): `Promise`\<[`Vm`](#vm-1)\>

Presses the ACPI power button of a VM.

The guest may take its time or ignore the request. [wait](#wait) returns when the VM has stopped.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<[`Vm`](#vm-1)\>

##### snapshot()

> **snapshot**(`name`, `directory`, `options?`): `Promise`\<[`Snapshot`](#snapshot-1)\>

Saves a VM to a new directory. [restore](#restore) restores it in another process.

The guest runs while its memory and disks are copied, except for a short pause, and the snapshot
contains the state at that pause. The promise resolves when the snapshot is on disk. This process
creates the files and passes them on, so the process of the VM can belong to another user, or
have no access to files. After a failure the directory is removed. A snapshot contains all
secrets of the guest, and only this user can read it.

The `signal` cancels the snapshot. The directory is then removed, and a VM that was paused for
the snapshot resumes at once.

The directory is always on the host of this program, even if the VM is on another host. A remote VM
is paused until all data has arrived.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `directory` | `string` |
| `options?` | [`SnapshotOptions`](#snapshotoptions) |

###### Returns

`Promise`\<[`Snapshot`](#snapshot-1)\>

##### start()

> **start**(`name`, `options?`): `Promise`\<[`Vm`](#vm-1)\>

Starts a new or stopped VM.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<[`Vm`](#vm-1)\>

##### stop()

> **stop**(`name`, `options?`): `Promise`\<[`Vm`](#vm-1)\>

Kills a VM immediately, without a shutdown of the guest. The VM can be started again.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<[`Vm`](#vm-1)\>

##### streamSnapshot()

> **streamSnapshot**(`name`, `options?`): `Promise`\<`Readable`\>

Saves a VM to a stream.

The VM is paused until the reader has taken all of the stream, and then resumes if it was
running. `kiln snapshot receive` stores the stream as a directory, and [restore](#restore) accepts it
from a file or a pipe. Both refuse an incomplete one. The signal ends the stream too, but
`timeoutMs` applies only until it begins.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `options?` | [`SnapshotOptions`](#snapshotoptions) |

###### Returns

`Promise`\<`Readable`\>

##### update()

> **update**(`name`, `update`, `options?`): `Promise`\<[`Vm`](#vm-1)\>

Changes a VM. Fields that are not in the update stay as they are. Only the deadline of a
stopped VM can change.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `update` | [`UpdateVm`](#updatevm) |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<[`Vm`](#vm-1)\>

##### useMergedLayer()

> **useMergedLayer**(`name`, `disk`, `count`, `merged`, `options?`): `Promise`\<[`Vm`](#vm-1)\>

Replaces the lowest `count` layers of a disk with the merged layer in a file, and returns the VM.

The content of the disk stays the same. The spec of the VM requires `lifecycle.forkable`, and the
guest is paused during the replacement. The command `kiln disk merge` creates the file from the
lowest layers in the spec, also while the VM is running. The file can also contain the layers
of [mergeUnlistedLayers](#mergeunlistedlayers).

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `disk` | `string` |
| `count` | `number` |
| `merged` | `string` |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<[`Vm`](#vm-1)\>

##### version()

> **version**(`options?`): `Promise`\<[`Version`](#version-1)\>

Returns the version of the Kiln process, and its features on this host.

To find out whether a feature is available, look it up in `features` rather than compare
versions. The same version can have fewer features on another host.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<[`Version`](#version-1)\>

##### vm()

> **vm**(`name`, `options?`): `Promise`\<[`Vm`](#vm-1)\>

Returns a VM.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<[`Vm`](#vm-1)\>

##### vms()

> **vms**(`options?`): `Promise`\<[`Vm`](#vm-1)[]\>

Returns all VMs of the process, of which there is at most one.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<[`Vm`](#vm-1)[]\>

##### wait()

> **wait**(`name`, `options?`): `Promise`\<[`Stop`](#stop-1)\>

Waits until a VM has stopped, and returns the reason. The `timeoutMs` does not apply.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `name` | `string` |
| `options?` | [`RequestOptions`](#requestoptions) |

###### Returns

`Promise`\<[`Stop`](#stop-1)\>

##### withSocket()

> **withSocket**(`socket`): [`Client`](#client)

Returns a client with the same options for another socket.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `socket` | `string` |

###### Returns

[`Client`](#client)

##### withTraceContext()

> **withTraceContext**(`traceparent`): [`Client`](#client)

Returns a client for the same process whose requests belong to a trace of OpenTelemetry.

`traceparent` is the context of the current span, in the format of the HTTP header of the same
name of W3C Trace Context. An invalid value has no effect, as the specification requires. How the
`kiln` process exports its spans is in
https://github.com/konradasb/kiln/blob/main/docs/tracing.md.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `traceparent` | `string` |

###### Returns

[`Client`](#client)

##### remote()

> `static` **remote**(`address`, `credentials`, `options?`): `Promise`\<[`Client`](#client)\>

Returns the client for a VM on another host, which `kiln expose` serves there, or a gateway that
serves several VMs.

This reads the credentials, but does not connect yet:

```ts
const client = await Client.remote("10.0.0.2:7443", {
  certificate: "client.pem",
  key: "client.key",
  hostAuthority: "clients.pem",
});
```

All paths in requests are those of the host of the VM, except for the directory of
[snapshot](#snapshot). A TCP connection cannot carry open files. Requests that need them reject with
a [NotPossibleRemotelyError](#notpossibleremotelyerror): [fork](#fork), [migrate](#migrate), [recordWorkingSet](#recordworkingset), the
addition of devices, the merge of disk layers, and paths such as `/dev/fd/5`. If the host refuses
the certificate of the client, the first request rejects with a [ConnectionLostError](#connectionlosterror).

The address can also be a URL with a path, which precedes that of the API. Its default port is
443. A gateway can identify its clients by access tokens:

```ts
const client = await Client.remote("https://gateway.example/team", {
  token: await readFile("/run/secrets/kiln-token", "utf8"),
});
```

The client sends the token with each request, only to this host and only over TLS. It never
follows a redirection. If the gateway refuses the token, a request rejects with an
[AccessDeniedError](#accessdeniederror). A client keeps its token, so create another client for a new one.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `address` | `string` |
| `credentials` | [`Credentials`](#credentials) \| [`TokenCredentials`](#tokencredentials) |
| `options?` | [`ClientOptions`](#clientoptions) |

###### Returns

`Promise`\<[`Client`](#client)\>

***

### Command

A command that [Agent.start](#start) started.

Read or `resume()` both outputs: like a program with a full pipe, the command waits while its output
is not read. `await using` ends the command at the end of the block.

#### Properties

| Property | Modifier | Type | Description |
| ------ | ------ | ------ | ------ |
| <a id="property-stderr"></a> `stderr` | `readonly` | `Readable` | The standard error. |
| <a id="property-stdin"></a> `stdin` | `readonly` | `Writable` | The standard input. The command sees its end after `stdin.end()` or `stdin.destroy()`. |
| <a id="property-stdout"></a> `stdout` | `readonly` | `Readable` | The standard output. With a terminal it includes the standard error. |

#### Methods

##### \[asyncDispose\]()

> **\[asyncDispose\]**(): `Promise`\<`void`\>

Ends the command at once, like [close](#close).

###### Returns

`Promise`\<`void`\>

##### close()

> **close**(): `Promise`\<`void`\>

Ends the command at once, with all of its processes. [wait](#wait-1) then rejects.

###### Returns

`Promise`\<`void`\>

##### kill()

> **kill**(`signal?`): `Promise`\<`void`\>

Sends the command a signal, `SIGTERM` by default. This does nothing if it has ended. While the
command does not read its input, the signal waits behind this input.

A number is that of Linux, which can differ from the one on this host. The promise is rejected
with a `RangeError` for 0 and for real-time signals.

###### Parameters

| Parameter | Type | Default value |
| ------ | ------ | ------ |
| `signal?` | `number` \| `Signals` | `"SIGTERM"` |

###### Returns

`Promise`\<`void`\>

##### resize()

> **resize**(`__namedParameters`): `Promise`\<`void`\>

Changes the size of the terminal.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `__namedParameters` | [`TerminalSize`](#terminalsize) |

###### Returns

`Promise`\<`void`\>

##### wait()

> **wait**(): `Promise`\<[`CommandEnding`](#commandending)\>

Waits until the command has ended and its output was read.

###### Returns

`Promise`\<[`CommandEnding`](#commandending)\>

***

### CommandError

A command failed, and [RunOptions.check](#property-check) was set.

#### Extends

- [`KilnError`](#kilnerror)

#### Constructors

##### Constructor

> **new CommandError**(`program`, `result`): [`CommandError`](#commanderror)

Makes the error for a result.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `program` | `string` |
| `result` | [`CommandResult`](#commandresult)\<`string` \| `Buffer`\<`ArrayBufferLike`\>\> |

###### Returns

[`CommandError`](#commanderror)

###### Overrides

[`KilnError`](#kilnerror).[`constructor`](#constructor-3)

#### Properties

| Property | Modifier | Type | Description |
| ------ | ------ | ------ | ------ |
| <a id="property-result"></a> `result` | `readonly` | [`CommandResult`](#commandresult)\<`string` \| `Buffer`\<`ArrayBufferLike`\>\> | The result of the command. |

***

### ConnectionLostError

The connection ended before the response arrived. Kiln may have handled the request or not.

#### Extends

- [`KilnError`](#kilnerror)

***

### CopyTooLargeError

The guest has sent more than the maximum size of a copy.

#### Extends

- [`AgentError`](#agenterror)

***

### DiskServerError

The disk server of a new disk does not accept connections, or does not answer.

#### Extends

- [`KilnError`](#kilnerror)

***

### GuestConnection

A connection to a TCP server in a guest, from [Agent.connect](#connect).

It is a `Duplex` stream, like a `Socket`. `end()` ends the data for the server, which can still
respond. The stream emits `end` only if the server has sent all its data. If the connection breaks
before that, the stream is destroyed with an [AgentError](#agenterror), which is a
[GuestConnectionResetError](#guestconnectionreseterror) if the server has reset it. Likewise, `destroy()` resets the
connection of the server unless the data has ended before.

#### Extends

- `Duplex`

***

### GuestConnectionResetError

The server in the guest has aborted the connection.

#### Extends

- [`AgentError`](#agenterror)

#### Properties

| Property | Modifier | Type | Default value | Description |
| ------ | ------ | ------ | ------ | ------ |
| <a id="property-code"></a> `code` | `readonly` | `"ECONNRESET"` | `"ECONNRESET"` | The code of the same error of a `Socket`. |

***

### GuestFileNotFoundError

The program, file, directory or user does not exist in the guest.

#### Extends

- [`AgentError`](#agenterror)

***

### GuestPermissionError

The guest denied the permission for the operation.

#### Extends

- [`AgentError`](#agenterror)

***

### InvalidResponseError

The response is invalid: the server is not Kiln, or its version is too new.

#### Extends

- [`KilnError`](#kilnerror)

***

### KilnError

Any error of this package, except for wrong arguments and the reason of an aborted signal.

#### Extends

- `Error`

#### Extended by

- [`CommandError`](#commanderror)
- [`AccessDeniedError`](#accessdeniederror)
- [`AgentError`](#agenterror)
- [`BackEndError`](#backenderror)
- [`ConnectionLostError`](#connectionlosterror)
- [`DiskServerError`](#diskservererror)
- [`InvalidResponseError`](#invalidresponseerror)
- [`LaunchError`](#launcherror)
- [`NotConnectedError`](#notconnectederror)
- [`NotPossibleRemotelyError`](#notpossibleremotelyerror)
- [`PortClosedError`](#portclosederror)
- [`ProblemError`](#problemerror)

#### Constructors

##### Constructor

> **new KilnError**(`message`, `options?`): [`KilnError`](#kilnerror)

Names the error after its class.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `message` | `string` |
| `options?` | `ErrorOptions` |

###### Returns

[`KilnError`](#kilnerror)

###### Overrides

`Error.constructor`

***

### LaunchError

A Kiln process did not start.

#### Extends

- [`KilnError`](#kilnerror)

***

### NotConnectedError

No process listens on the socket or the address: the VM does not exist yet or any more.

A VM on another host can have other causes, such as an invalid certificate.

#### Extends

- [`KilnError`](#kilnerror)

***

### NotPossibleRemotelyError

The request requires open files, which cannot be sent to another host.

#### Extends

- [`KilnError`](#kilnerror)

***

### OutputTooLargeError

A command has written more than the maximum size of its output, and was killed.

#### Extends

- [`AgentError`](#agenterror)

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-stderr-1"></a> `stderr` | `string` \| `Buffer`\<`ArrayBufferLike`\> \| `undefined` | The beginning of the standard error, after [Agent.run](#run). |
| <a id="property-stdout-1"></a> `stdout` | `string` \| `Buffer`\<`ArrayBufferLike`\> \| `undefined` | The beginning of the standard output, after [Agent.run](#run). |

***

### PortClosedError

The guest is running, but no program listens on the port.

#### Extends

- [`KilnError`](#kilnerror)

***

### ProblemError

An error that Kiln has reported. Its code identifies the cause.

```ts
try {
  await client.start("web");
} catch (error) {
  if (!(error instanceof ProblemError && error.code === ErrorCode.VmNotFound)) throw error;
}
```

#### Extends

- [`KilnError`](#kilnerror)

#### Constructors

##### Constructor

> **new ProblemError**(`problem`, `options?`): [`ProblemError`](#problemerror)

Makes the error for a problem.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `problem` | [`Problem`](#problem) |
| `options?` | `ErrorOptions` |

###### Returns

[`ProblemError`](#problemerror)

###### Overrides

[`KilnError`](#kilnerror).[`constructor`](#constructor-3)

#### Properties

| Property | Modifier | Type | Description |
| ------ | ------ | ------ | ------ |
| <a id="property-problem"></a> `problem` | `readonly` | [`Problem`](#problem) | The details: the failed operation, the cause and the fix. |

#### Accessors

##### code

###### Get Signature

> **get** **code**(): [`ErrorCode`](#errorcode)

The stable error code. Newer versions of Kiln may have others.

###### Returns

[`ErrorCode`](#errorcode)

***

### Process

A Kiln process that this program has started, together with a client for its API.

[kill](#kill-1) kills the process and its VM, as does `await using` at the end of the scope. Otherwise
the process ends when its VM is deleted, and survives the end of this program.

#### Extends

- [`Client`](#client)

#### Constructors

##### Constructor

> **new Process**(`socket`, `process`, `options?`, `launchId?`): [`Process`](#process)

Creates the client for a process that serves an API socket. The process reports the launch ID.

###### Parameters

| Parameter | Type |
| ------ | ------ |
| `socket` | `string` |
| `process` | `ChildProcess` |
| `options?` | [`ClientOptions`](#clientoptions) |
| `launchId?` | `string` |

###### Returns

[`Process`](#process)

###### Overrides

[`Client`](#client).[`constructor`](#constructor-1)

#### Properties

| Property | Modifier | Type | Description |
| ------ | ------ | ------ | ------ |
| <a id="property-process"></a> `process` | `readonly` | `ChildProcess` | The process itself. It does not keep this program running. |

#### Accessors

##### socket

###### Get Signature

> **get** **socket**(): `string`

The path of the socket.

###### Returns

`string`

###### Overrides

[`Client`](#client).[`socket`](#socket)

#### Methods

##### \[asyncDispose\]()

> **\[asyncDispose\]**(): `Promise`\<`void`\>

Kills the process, like [kill](#kill-1).

###### Returns

`Promise`\<`void`\>

##### kill()

> **kill**(): `Promise`\<`void`\>

Kills the process together with its VM, and waits until the process has ended.

The `command` of the launch can be a wrapper that runs Kiln in another process, such as `sudo`
or a shell script, and that does not pass SIGKILL on. This method then deletes the VM over the
API, and kills the wrapper if it has not ended after 1 s. A process of Kiln that has no VM yet
only ends if the wrapper passes SIGTERM on.

###### Returns

`Promise`\<`void`\>

## Interfaces

### AgentOptions

The options of an [Agent](#agent).

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-patiencems"></a> `patienceMs?` | `number` | The time limit in milliseconds for the agent to start, for example in a guest that is still booting. For [Agent.connect](#connect), it includes the start of the server. The default is 10 s. |

***

### BalloonOverrides

Changed settings of the balloon.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-size"></a> `size?` | `string` | The new target size of the balloon. |

***

### BalloonSpec

The memory balloon of a VM. The host reclaims the memory that the guest puts into the balloon or
reports as free.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-deflate_on_oom"></a> `deflate_on_oom?` | `boolean` | Whether the guest takes memory back from the balloon before its kernel kills a process for lack of memory. |
| <a id="property-free_page_reporting"></a> `free_page_reporting?` | `boolean` | Whether the guest continuously reports free memory to the host. The guest can use that memory again at any time. |
| <a id="property-size-1"></a> `size?` | `string` | The target size of the balloon, a multiple of 4KiB. The guest cannot use this memory, except through `deflate_on_oom`. The size can be changed while the VM runs. |

***

### BalloonStatus

The state of a VM's balloon.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-actual_size"></a> `actual_size` | `string` | The size that the guest has reported. |
| <a id="property-guest"></a> `guest?` | [`GuestMemoryUse`](#guestmemoryuse) \| `null` | The guest's memory statistics. Absent if the guest is not running or has not answered in time. |
| <a id="property-size-2"></a> `size` | `string` | The target size, as in the spec. |

***

### BootOverrides

Changed paths of the boot images, which are used when the VM starts again.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-firmware"></a> `firmware?` | `string` \| `null` | The path of the UEFI firmware. |
| <a id="property-initramfs"></a> `initramfs?` | `string` \| `null` | The path of the initramfs. |
| <a id="property-kernel"></a> `kernel?` | `string` \| `null` | The path of the kernel. |

***

### BootSpec

The boot images and the kernel command line.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-arguments"></a> `arguments?` | `string` \| `null` | The kernel command line. By default, Kiln generates it from the devices of the VM, and appends the one in a unified kernel image. |
| <a id="property-extra_arguments"></a> `extra_arguments?` | `string` \| `null` | Arguments that are appended to the kernel command line. |
| <a id="property-firmware-1"></a> `firmware?` | `string` \| `null` | UEFI firmware to start instead of a kernel: `CLOUDHV.fd` of EDK2, or `rust-hypervisor-firmware`. It starts the boot loader of the first bootable disk, which selects the kernel and its arguments. Only for x86-64. |
| <a id="property-initramfs-1"></a> `initramfs?` | `string` \| `null` | The initial RAM filesystem. It replaces the one in a unified kernel image. |
| <a id="property-kernel-1"></a> `kernel?` | `string` \| `null` | The kernel: an ELF file such as `vmlinux`, or a `bzImage`. On aarch64, a file in the format `Image`, which can be compressed. On both, also a unified kernel image. Required without `firmware`. |

***

### Child

A VM that [Client.fork](#fork) creates.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-cid"></a> `cid?` | `number` | The vsock CID of its guest, which is random by default. |
| <a id="property-disks"></a> `disks?` | `Record`\<`string`, [`Overlay`](#overlay)\> | Its overlays, by the IDs of the disks. By default an overlay has the kind of the parent's: an unnamed file in the same directory, or a file beside the old one, such as `web.overlay.1`. This program must be able to read the old one, and checks that the file is an overlay, because the process of the parent reports the path. If you do not trust its guest, name the new overlays yourself. |
| <a id="property-keepoutput"></a> `keepOutput?` | `string` | How much of the newest output `stdout` keeps, such as `4MiB`, if it is a file. |
| <a id="property-metadata"></a> `metadata?` | `Record`\<`string`, `unknown`\> | The metadata of its guest, which is that of the parent by default. |
| <a id="property-name"></a> `name` | `string` | Its name. |
| <a id="property-networks"></a> `networks?` | `Record`\<`string`, [`ChildNetwork`](#childnetwork)\> | The networks of its network cards, by their IDs: all that its parent has. |
| <a id="property-socket"></a> `socket` | `string` | Where its process serves the API. The fork creates this socket, and removes it again if the child does not exist in the end. After that the caller removes it. |
| <a id="property-stderr-2"></a> `stderr?` | `number` | The descriptor of its standard error, where Kiln logs. It is that of the parent by default. |
| <a id="property-stdin-1"></a> `stdin?` | `number` | The descriptor of its standard input, which is that of the parent by default. |
| <a id="property-stdout-2"></a> `stdout?` | `number` | The descriptor of its standard output, which is that of the parent by default. The console output of the guest goes there, unless the parent has no console. |
| <a id="property-vsock-1"></a> `vsock?` | `string` | Where programs on the host connect to reach its guest. This is required if the parent has vsock. It is created and removed like `socket`. |

***

### ClientOptions

The options of a [Client](#client).

#### Extended by

- [`LaunchOptions`](#launchoptions)

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-command"></a> `command?` | readonly `string`[] | The `kiln` program, with arguments that precede the command. The default is `["kiln"]`. The client runs `kiln relay` for requests with open files, which Node.js cannot send itself. |
| <a id="property-timeoutms"></a> `timeoutMs?` | `number` | How long each request may take, in milliseconds. By default there is no limit. After that the request rejects with a `DOMException` named `TimeoutError`. Kiln may have handled it all the same. |

***

### CommandEnding

How a command ended. One of the two is a number.

#### Extended by

- [`CommandResult`](#commandresult)

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-exitcode"></a> `exitCode` | `number` \| `null` | The exit code, unless a signal ended the command. |
| <a id="property-signal"></a> `signal` | `number` \| `null` | The number in Linux of the signal that ended the command, if one did. |

***

### CommandResult

The result of a command that has ended.

#### Extends

- [`CommandEnding`](#commandending)

#### Type Parameters

| Type Parameter |
| ------ |
| <a id="type-parameter-output"></a> `Output` |

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-stderr-3"></a> `stderr` | `Output` | All of its standard error. |
| <a id="property-stdout-3"></a> `stdout` | `Output` | All of its standard output. |

***

### CopyOutOptions

The options of [Agent.copyOut](#copyout).

#### Extends

- [`RequestOptions`](#requestoptions)

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-maxsize"></a> `maxSize?` | `number` | The maximum size in bytes: the content of all files, and 4 KiB for each file, directory and link in a copied directory. If the guest sends more, [Agent.copyOut](#copyout) rejects with a [CopyTooLargeError](#copytoolargeerror). By default, the size is unlimited. |

***

### CpuProfile

The CPU that the guest sees, so that the guest can move between hosts with different processors.
With `level` or `features`, the guest gets exactly these features. Without either, it gets the
features of the host.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-address_bits"></a> `address_bits?` | `number` \| `null` | The width of physical addresses in bits. The default is that of the host. |
| <a id="property-architecture"></a> `architecture?` | [`CpuArchitecture`](#cpuarchitecture) | The architecture of the hosts. The default is x86-64. |
| <a id="property-features"></a> `features?` | `string`[] | Additional features, by their names in Linux, such as `aes`. The host must support all of them. |
| <a id="property-level"></a> `level?` | [`CpuLevel`](#cpulevel) \| `null` | The microarchitecture level of x86-64, together with the mitigations that the host offers. |
| <a id="property-midr"></a> `midr?` | `string` \| `null` | The required model of the host's processor, for aarch64: the value of `MIDR_EL1` in hexadecimal notation, such as `0x413fd0c1`. The default is any model. |
| <a id="property-signature"></a> `signature?` | [`CpuSignature`](#cpusignature) \| `null` | The processor model that the guest sees, for x86-64. The default is that of the host. Kernels choose mitigations by the model. |
| <a id="property-vendor"></a> `vendor?` | [`CpuVendor`](#cpuvendor) \| `null` | The required vendor of the host's processor, for x86-64. The default is any vendor. |
| <a id="property-without"></a> `without?` | `string`[] | Features to hide from the guest, together with all features that depend on them. |

***

### CpuSignature

A processor model, in the numbers that `lscpu` shows.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-family"></a> `family` | `number` | The family. |
| <a id="property-model"></a> `model` | `number` | The model within the family. |
| <a id="property-stepping"></a> `stepping` | `number` | The revision of the model. |

***

### CpuSpec

The vCPUs of a VM.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-count"></a> `count?` | `number` | The number of vCPUs. With a `max`, the number can be changed while the VM runs. |
| <a id="property-hyper_v"></a> `hyper_v?` | `boolean` | Whether the guest has the Hyper-V interface of KVM. Windows requires it for an efficient clock, and for not failing when the VM was paused. Linux guests do not need it. Only for x86-64. |
| <a id="property-max"></a> `max?` | `number` \| `null` | The maximum number of vCPUs while the VM runs. By default, the number is fixed. Each possible vCPU needs a thread and some memory of the host, even if the guest cannot use it. |
| <a id="property-nested_virtualization"></a> `nested_virtualization?` | `boolean` | Whether the guest can run VMs itself. This exposes more of the host's kernel to the guest. Only for x86-64. |
| <a id="property-performance_counters"></a> `performance_counters?` | `boolean` | Whether the guest can use hardware performance counters. They make some boots slower. |
| <a id="property-profile"></a> `profile?` | [`CpuProfile`](#cpuprofile) \| `null` | The CPU features of the guest, for guests that move between hosts with different processors. The default is all features of the host. |

***

### CpuUpdate

Changes to the vCPUs of a VM.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-count-1"></a> `count?` | `number` \| `null` | The new number of vCPUs, from 1 up to `max` in the spec. The guest can use additional vCPUs at once, and releases vCPUs asynchronously. |

***

### CreateOptions

The options of [Client.create](#create) and [Client.run](#run-1).

#### Extends

- [`RequestOptions`](#requestoptions)

#### Extended by

- [`RestoreOptions`](#restoreoptions)

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-networks-1"></a> `networks?` | `Readonly`\<`Record`\<`string`, [`NewAutomaticNetwork`](#newautomaticnetwork)\>\> | New networks for network cards with the backend `automatic`, keyed by the ID of the card. A Kiln process in a jail cannot create such a network itself. |

***

### Credentials

The PEM files of a client on another host.

https://github.com/konradasb/kiln/blob/main/docs/remote-access.md describes how to create them.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-certificate"></a> `certificate` | `string` | The path of the client's certificate chain, starting with its own certificate. |
| <a id="property-hostauthority"></a> `hostAuthority` | `string` | The path of the certificates of the authorities that sign host certificates. The client trusts no other authority, not even the ones that Node.js trusts by default. |
| <a id="property-key"></a> `key` | `string` | The path of the private key of the client's certificate. |

***

### DeadlineSpec

A deadline that a client must extend before it passes. A deadline without any field has no
effect, and removes an existing one.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-action"></a> `action?` | [`DeadlineAction`](#deadlineaction) \| `null` | What happens when the deadline passes. |
| <a id="property-after_ms"></a> `after_ms?` | `number` \| `null` | The time until the deadline, in milliseconds. It counts from the creation of the VM in its process, or from the last change of the deadline, and includes the time during which the host is suspended. |

***

### DiskOverrides

The changed host side of a disk.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-direct_io"></a> `direct_io?` | `boolean` \| `null` | Whether the disk bypasses the page cache of the host. The files of a snapshot on a tmpfs require `false`. |
| <a id="property-layer_server"></a> `layer_server?` | [`LayerServerSpec`](#layerserverspec) \| `null` | The disk server for layers, in place of the previous one. The layers from the previous server keep the names of their images, unless `layers` replaces them. |
| <a id="property-layers"></a> `layers?` | `string`[] \| `null` | All layers below the overlay that are not part of a snapshot. They replace a saved layer that was passed as an open file, such as `/dev/fd/N/NAME`. |
| <a id="property-overlay"></a> `overlay?` | `string` \| `null` | The path of the overlay. If the snapshot contains the disk, this is a new overlay. Otherwise, the file must be the overlay of the saved VM, or a copy, with the contents from the time of the snapshot. |
| <a id="property-path"></a> `path?` | `string` \| `null` | The path of the image or block device, or of the socket of the disk server. The size and the contents of the disk must be the same as at the time of the snapshot. |
| <a id="property-rate_limit"></a> `rate_limit?` | [`RateLimitSpec`](#ratelimitspec) \| `null` | The rate limit of the disk. An empty limit removes it. |
| <a id="property-rate_limit_group"></a> `rate_limit_group?` | `string` \| `null` | The name of the entry of `rate_limits` that the disk shares with other devices. |
| <a id="property-referenced_files"></a> `referenced_files?` | `string`[] \| `null` | All further files of an image that is not `raw`, such as backing files. |
| <a id="property-temporary_overlay"></a> `temporary_overlay?` | `string` \| `null` | The directory for a new temporary overlay. The snapshot must contain the disk. |

***

### DiskServerSpec

An image that a disk server fetches on demand.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-image"></a> `image` | `string` | The name of the image. Only the server interprets it. |
| <a id="property-on_timeout"></a> `on_timeout?` | [`OnDiskTimeout`](#ondisktimeout) | The action if a read exceeds the timeout. |
| <a id="property-timeout_ms"></a> `timeout_ms?` | `number` \| `null` | How long a read of the guest waits for the server, in milliseconds. The same limit applies to the first connection to the server. The default is 60000. |

***

### DiskSpec

A disk.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-direct_io-1"></a> `direct_io?` | `boolean` | Whether the disk bypasses the page cache of the host, for its image, its overlay and its layers. The memory use of the host is then predictable, but repeated reads reach the storage. The file systems must support direct I/O, which a tmpfs does not. Not available with a disk server. The size of an image that the guest writes to must be a multiple of the block size of the storage, at most 4096 bytes. |
| <a id="property-format"></a> `format?` | [`DiskFormat`](#diskformat) | The image format. Kiln never guesses the format from the contents. The guest cannot write to an image that is not `raw`, so the disk requires an overlay or `read_only`. |
| <a id="property-id"></a> `id?` | `string` \| `null` | The ID of the disk. The default is `disk0` for the first disk. |
| <a id="property-layer_server-1"></a> `layer_server?` | [`LayerServerSpec`](#layerserverspec) \| `null` | The disk server for the layers whose path begins with that of its socket. It provides the file of each layer on demand while the guest runs. |
| <a id="property-layers-1"></a> `layers?` | `string`[] | Read-only overlays between the disk and `overlay`, the lowest first, which were frozen when the VM was forked. Any number of VMs can share them. Layers from temporary overlays have no path and are not listed. `/dev/fd/N/NAME` is a file in an open directory that the client sends with the request. With `layer_server`, `SOCKET/IMAGE` is an image of this server. |
| <a id="property-overlay-1"></a> `overlay?` | `string` \| `null` | The path of a file that receives all writes of the guest, while the disk remains unmodified. VMs with separate overlays can share a disk. A missing or empty file is a new overlay. |
| <a id="property-path-1"></a> `path` | `string` | The path of the image or block device. With `server`, the path of the Unix socket of the disk server. |
| <a id="property-queues"></a> `queues?` | `number` | The number of queues for requests. With several queues, the vCPUs of the guest send requests in parallel, and the threads of `io.workers` serve them. Linux uses at most one for each vCPU. All queues share the rate limits. |
| <a id="property-rate_limit-1"></a> `rate_limit?` | [`RateLimitSpec`](#ratelimitspec) \| `null` | The rate limit of the disk. A flush counts as one operation without bytes. |
| <a id="property-rate_limit_group-1"></a> `rate_limit_group?` | `string` \| `null` | The name of the entry of `rate_limits` that the disk shares with other devices. That limit applies in addition to `rate_limit`. |
| <a id="property-read_only"></a> `read_only?` | `boolean` | Whether the disk is read-only for the guest. |
| <a id="property-referenced_files-1"></a> `referenced_files?` | `string`[] | All further files of an image that is not `raw`, such as the backing files of a `qcow2` image. Kiln opens no file that only the image names. A name in the image selects the file in this list with the same file name, in any directory. |
| <a id="property-server"></a> `server?` | [`DiskServerSpec`](#diskserverspec) \| `null` | The settings of a disk server, a program that fetches the image on demand while the guest runs. The guest cannot write to the image, so the disk requires an overlay or `read_only`. |
| <a id="property-size-3"></a> `size?` | `string` | The minimum size of a disk with an overlay, which can be larger than its image. The part beyond the end of the image initially contains zeros. The default is the size of the image. If the overlay already has a larger disk, for example after a resize, that size applies. |
| <a id="property-temporary_overlay-1"></a> `temporary_overlay?` | `string` \| `null` | The directory for an unnamed overlay that is discarded with the VM, in place of `overlay`. Flushes are free, because the data does not outlive the VM. |

***

### DiskUpdate

Changes to a disk.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-rate_limit-2"></a> `rate_limit?` | [`RateLimitSpec`](#ratelimitspec) \| `null` | The new rate limit. An empty limit removes it. |
| <a id="property-size-4"></a> `size?` | `string` | The new size, a multiple of 512 bytes. A disk with an overlay can only grow. Without an overlay, a smaller file is grown, if the guest can write to it. Any other file or block device must already have this size. |

***

### Dump

A completed crash dump.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-kernel-2"></a> `kernel?` | `string` \| `null` | The release of the guest's Linux kernel, such as `6.12.63`. Without this, the memory has no description of a Linux kernel (`VMCOREINFO`), and debuggers may not recognise the dump. |

***

### EventsOptions

The options of [Client.events](#events).

#### Extends

- [`RequestOptions`](#requestoptions)

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-after"></a> `after?` | `number` | The ID of an event. Only later events are returned. |

***

### ForkedChild

A child after the fork.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-client"></a> `client` | [`Client`](#client) | The client for its process. The first request waits until the VM is there. |
| <a id="property-error"></a> `error?` | [`ProblemError`](#problemerror) | Why the host refused a process, if it did. The VM does not exist then. |
| <a id="property-name-1"></a> `name` | `string` | Its name. |
| <a id="property-process-1"></a> `process?` | [`HostProcess`](#hostprocess) | Its process, if it has one. |

***

### ForkOptions

The options of [Client.fork](#fork).

#### Extends

- [`RequestOptions`](#requestoptions)

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-overlays"></a> `overlays?` | `Record`\<`string`, [`Overlay`](#overlay)\> | The new overlays of the VM itself, by the IDs of its disks. The old overlay becomes a layer that all children read. The default for a disk is that of [Child.disks](#property-disks). |
| <a id="property-paused"></a> `paused?` | `boolean` | Whether the children stay paused until [Client.resume](#resume). |

***

### Forks

The result of a fork.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-children"></a> `children` | [`ForkedChild`](#forkedchild)[] | The children, in the order of the request. |
| <a id="property-vm"></a> `vm` | [`Vm`](#vm-1) | The parent after the fork. Its disks have new overlays if its guest had written to them. |

***

### GuestMemoryUse

Memory statistics reported by the guest. The guest is not trusted, and may omit any of them.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-available"></a> `available?` | `string` | Memory that programs can still obtain without swapping. |
| <a id="property-file_caches"></a> `file_caches?` | `string` | Memory that caches file contents and can be reclaimed. |
| <a id="property-free"></a> `free?` | `string` | Unused memory. |
| <a id="property-major_faults"></a> `major_faults?` | `number` \| `null` | The number of page faults since boot that waited for a disk. |
| <a id="property-minor_faults"></a> `minor_faults?` | `number` \| `null` | The number of all other page faults since boot. |
| <a id="property-out_of_memory_kills"></a> `out_of_memory_kills?` | `number` \| `null` | The number of processes that the guest kernel has killed for lack of memory since boot. |
| <a id="property-swapped_in"></a> `swapped_in?` | `string` | The amount of data read from swap space since boot. |
| <a id="property-swapped_out"></a> `swapped_out?` | `string` | The amount of data written to swap space since boot. |
| <a id="property-total"></a> `total?` | `string` | The memory usable by the guest, without what its kernel reserves at boot. Linux includes the balloon only if `deflate_on_oom` is set. |

***

### HostDeviceSpec

A PCI device of the host that the guest uses with its own driver, such as an NVMe disk, a network
card or a virtual function of one. The device must be bound to `vfio-pci`, and belongs to the VM
as long as the VM exists.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-address"></a> `address` | `string` | The PCI address on the host, such as `0000:01:00.0`. `lspci -D` lists the addresses. |
| <a id="property-id-1"></a> `id?` | `string` \| `null` | The ID of the device. The default is `host0` for the first device. |

***

### HostProcess

A process on the host.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-id-2"></a> `id` | `number` | The process ID. |

***

### IoOverrides

Changed settings of the I/O threads.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-workers"></a> `workers?` | `number` \| `null` | The number of threads that serve device queues. |

***

### IoSpec

Settings of the I/O threads.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-workers-1"></a> `workers?` | `number` | The number of threads that serve device queues. |

***

### Jail

The isolation of the process of a VM.

A guest that escapes from its VM cannot access the host. The process sees only the files in the root
directory, and runs as an unprivileged user. All paths in its requests, such as those in a
[VmSpec](#vmspec), are relative to the jail. The caller must place the files of the VM there, and make
writable files belong to the user. The files are not removed with the VM.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-controlgroup"></a> `controlGroup?` | `string` | The cgroup (version 2) to join, such as `kiln/web`. It is created if it does not exist. |
| <a id="property-controlgrouplimits"></a> `controlGroupLimits?` | `Record`\<`string`, `string`\> | The limits of the cgroup by file name, such as `{"memory.max": "1G"}`. |
| <a id="property-filesize"></a> `fileSize?` | `string` | The maximum size of a file that the process writes to, such as `10GiB`. |
| <a id="property-group"></a> `group?` | `number` | The group ID of the process. The default is the same number as the user ID. |
| <a id="property-networknamespace"></a> `networkNamespace?` | `string` | The network namespace to join, such as `/run/netns/web`. The default is a new, empty one. |
| <a id="property-openfiles"></a> `openFiles?` | `number` | The maximum number of open files of the process. |
| <a id="property-root"></a> `root` | `string` | The directory that becomes the root of the file system. |
| <a id="property-socket-1"></a> `socket?` | `string` | The path of the API socket in the jail. The default is `/run/api.sock`. |
| <a id="property-user"></a> `user` | `number` | The user ID of the process. Each VM should have its own user, because processes of the same user can access each other. |

***

### LaunchOptions

The options of [launch](#launch) and [launchInJail](#launchinjail).

#### Extends

- [`ClientOptions`](#clientoptions)

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-cwd"></a> `cwd?` | `string` | The working directory of the process. |
| <a id="property-detached"></a> `detached?` | `boolean` | Whether the process has a session of its own, as with `spawn` in `node:child_process`. Ctrl-C in the terminal of this program then does not end the VM. The default is `false`. |
| <a id="property-env"></a> `env?` | `ProcessEnv` | The environment of the process. By default it is that of this process. |
| <a id="property-gid"></a> `gid?` | `number` | The group of the process, by number. |
| <a id="property-patiencems-1"></a> `patienceMs?` | `number` | How long the start may take, in milliseconds. The default is 10 s, and a few ms are normal. |
| <a id="property-stderr-4"></a> `stderr?` | `number` \| `"inherit"` \| `"ignore"` | The standard error, by descriptor. By default a [LaunchError](#launcherror) contains it. |
| <a id="property-stdout-4"></a> `stdout?` | `number` \| `"inherit"` \| `"ignore"` | The standard output, by descriptor. It receives the console output of the guest by default. |
| <a id="property-uid"></a> `uid?` | `number` | The user of the process, by number. |

***

### LayerCounts

The numbers of the layers of a disk at the start of a merge.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-listed"></a> `listed` | `number` | The number of layers in the spec of the disk. They are below the merged layer. |
| <a id="property-unlisted"></a> `unlisted` | `number` | The number of layers in the file. The file stays empty if this is 0. |

***

### LayerServerSpec

A disk server that provides layers on demand.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-on_timeout-1"></a> `on_timeout?` | [`OnDiskTimeout`](#ondisktimeout) | The action if a read exceeds the timeout. |
| <a id="property-socket-2"></a> `socket` | `string` | The path of the Unix socket of the disk server. |
| <a id="property-timeout_ms-1"></a> `timeout_ms?` | `number` \| `null` | How long a read of the guest waits for the server, in milliseconds. The same limit applies to the connection for each layer before the guest runs. The default is 60000. |

***

### LifecycleOverrides

Changed reactions to lifecycle events of a VM.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-deadline"></a> `deadline?` | [`DeadlineSpec`](#deadlinespec) \| `null` | The deadline, which counts from the creation of the new VM. By default, it is as long as that of the saved VM. An empty deadline removes it. |
| <a id="property-forkable"></a> `forkable?` | `boolean` \| `null` | Whether the VM can be forked while it runs. |
| <a id="property-on_panic"></a> `on_panic?` | [`OnPanic`](#onpanic) \| `null` | The reaction to a panic of the guest kernel. |
| <a id="property-on_reboot"></a> `on_reboot?` | [`OnReboot`](#onreboot) \| `null` | The reaction to a reboot of the guest. |
| <a id="property-on_stop"></a> `on_stop?` | [`OnStop`](#onstop) \| `null` | What the process does after the VM has stopped. The default is `stay`, regardless of the saved VM. |
| <a id="property-panic_dump"></a> `panic_dump?` | `string` \| `null` | The file for a crash dump when the guest kernel panics. |
| <a id="property-panic_snapshot"></a> `panic_snapshot?` | `string` \| `null` | The directory for a snapshot of the VM when the guest kernel panics. |
| <a id="property-shutdown_timeout_ms"></a> `shutdown_timeout_ms?` | `number` \| `null` | Time limit for a graceful shutdown, in milliseconds. |

***

### LifecycleSpec

Reactions to lifecycle events of a VM.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-deadline-1"></a> `deadline?` | [`DeadlineSpec`](#deadlinespec) \| `null` | The deadline at which Kiln pauses or kills the VM, unless a client extends it before. It holds without any client, so it also limits a VM that nobody controls any more. |
| <a id="property-forkable-1"></a> `forkable?` | `boolean` | Whether the VM can be forked while it runs. The seccomp filter of a forkable VM allows more system calls, which a compromised process could also use. |
| <a id="property-hotplug"></a> `hotplug?` | `boolean` | Whether devices, such as disks and network cards, can be added and removed while the VM runs. The guest then has 31 hotplug slots, and the seccomp filter allows more system calls, as with `forkable`. |
| <a id="property-on_panic-1"></a> `on_panic?` | [`OnPanic`](#onpanic) | The reaction to a panic of the guest kernel. Kiln learns of it if the kernel has a driver for the pvpanic device. |
| <a id="property-on_reboot-1"></a> `on_reboot?` | [`OnReboot`](#onreboot) | The reaction to a reboot of the guest. |
| <a id="property-on_stop-1"></a> `on_stop?` | [`OnStop`](#onstop) \| `null` | What the process does after the VM has stopped. The default is `exit` for `kiln run` and `stay` otherwise. |
| <a id="property-panic_dump-1"></a> `panic_dump?` | `string` \| `null` | The file for a crash dump when the guest kernel panics: an ELF core file for debuggers such as `crash` and `drgn`. Kiln creates the file with the VM. It stays empty until the first panic, and always contains the dump of the last one. The dump contains all secrets in the memory of the guest. |
| <a id="property-panic_snapshot-1"></a> `panic_snapshot?` | `string` \| `null` | The directory for a snapshot of the VM when the guest kernel panics. Kiln creates the files with the VM. They stay empty until the first panic, and later panics do not replace the snapshot. It contains the memory and all disks with an overlay, and can be restored like any other. It cannot be combined with `panic_dump`. |
| <a id="property-shutdown_timeout_ms-1"></a> `shutdown_timeout_ms?` | `number` | Time limit for a graceful shutdown, in milliseconds. It applies when the process of the VM receives a signal such as `SIGTERM`, and to `kiln stop`. The VM is then killed. |

***

### LifecycleUpdate

Changes to the reactions to lifecycle events.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-deadline-2"></a> `deadline?` | [`DeadlineSpec`](#deadlinespec) \| `null` | The new deadline, which counts from now. An empty deadline removes it. The VM can be in any state. A VM that was paused at its deadline stays paused until a client resumes it. |

***

### MemoryOverrides

Changed settings of guest memory.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-huge_pages"></a> `huge_pages?` | [`HugePages`](#hugepages) \| `null` | The pages of the host that contain the memory. |
| <a id="property-prefault"></a> `prefault?` | `boolean` \| `null` | Whether the host allocates all memory before the guest runs. |
| <a id="property-shared"></a> `shared?` | `boolean` \| `null` | Whether other processes can receive the memory, so that vhost-user devices can be added while the VM runs. |
| <a id="property-track_changes"></a> `track_changes?` | `boolean` \| `null` | Whether to track changes to memory from now on, so that snapshots can be incremental to the one that the VM is restored from. |

***

### MemorySpec

The memory of a VM.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-huge_pages-1"></a> `huge_pages?` | [`HugePages`](#hugepages) | The pages of the host that contain the memory. |
| <a id="property-max-1"></a> `max?` | `string` | The maximum size while the VM runs. By default, the size is fixed. The difference from `size` must be a multiple of the step: 2MiB for a `max` of up to 1GiB, and more for a larger one, such as 8MiB for 4GiB. The guest needs a virtio-mem driver. |
| <a id="property-prefault-1"></a> `prefault?` | `boolean` | Whether the host allocates all memory before the guest starts. By default, it allocates each page at the first use. A restore then reads all memory before the guest runs. |
| <a id="property-shared-1"></a> `shared?` | `boolean` | Whether other processes can receive the memory, so that vhost-user devices can be added while the VM runs. The memory of a VM with such devices in `vhost_user` is always shared. Shared memory has no transparent huge pages, and a restore reads all of it before the guest runs. |
| <a id="property-size-5"></a> `size?` | `string` | The size at boot, a multiple of 4KiB. With a `max`, the size can be changed while the VM runs, but not to less than the size at boot. |
| <a id="property-track_changes-1"></a> `track_changes?` | `boolean` | Whether to track changes to memory from the first snapshot or restore on, so that later snapshots can be incremental. Tracking makes the guest slower. The back ends of vhost-user devices must then be able to log their writes. |

***

### MemoryUpdate

Changes to the memory of a VM.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-size-6"></a> `size?` | `string` | The new target size, from the size at boot up to `max` in the spec. The change is asynchronous, and the guest keeps memory that it cannot free. |

***

### MigrationOptions

The options of [Client.migrate](#migrate).

#### Extends

- [`RequestOptions`](#requestoptions)

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-copyoverlays"></a> `copyOverlays?` | readonly `string`[] | The IDs of the disks whose persistent `overlay` is copied. The destination creates the files, which must not exist there, and needs only the image and the layers of each disk. The files at the source remain, and are outdated. Both hosts need a later version than Kiln 1.0. |
| <a id="property-maxpausems"></a> `maxPauseMs?` | `number` | The maximum pause of the guest for the memory and the copied overlays that remain at the end, in milliseconds. If Kiln expects a longer pause, the migration fails. The default is 300. |
| <a id="property-overrides"></a> `overrides?` | [`SpecOverrides`](#specoverrides) | The settings that differ at the destination, such as the paths of sockets. |

***

### NetworkOverrides

The changed host side of a network card.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-backend"></a> `backend?` | [`NetworkBackend`](#networkbackend) \| `null` | The kind of network. The default is `tap` if only `tap` is given, and `user` if only `socket` is given. |
| <a id="property-ports"></a> `ports?` | `string`[] \| `null` | The published ports of a `user` network, replacing all previous ones. |
| <a id="property-rate_limit_group-2"></a> `rate_limit_group?` | `string` \| `null` | The name of the entry of `rate_limits` that the card shares with other devices. |
| <a id="property-reach"></a> `reach?` | `string`[] \| `null` | The destinations that the guest may reach. |
| <a id="property-receive_rate_limit"></a> `receive_rate_limit?` | [`RateLimitSpec`](#ratelimitspec) \| `null` | The rate limit for frames to the guest. An empty limit removes it. |
| <a id="property-send_rate_limit"></a> `send_rate_limit?` | [`RateLimitSpec`](#ratelimitspec) \| `null` | The rate limit for frames from the guest. An empty limit removes it. |
| <a id="property-socket-3"></a> `socket?` | `string` \| `null` | The Unix socket of a running `passt`, for the backend `user`. It replaces the published ports. With `backend = "user"` and without a socket, Kiln starts `passt`. |
| <a id="property-tap"></a> `tap?` | `string` \| `null` | The name of the tap device. Its MTU must be the same as before. |
| <a id="property-vhost"></a> `vhost?` | `boolean` \| `null` | Whether the host kernel serves the queues, with vhost-net. A new `backend` other than `tap` disables it. |

***

### NetworkSpec

A network card.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-backend-1"></a> `backend?` | [`NetworkBackend`](#networkbackend) | The host side of the card. |
| <a id="property-id-3"></a> `id?` | `string` \| `null` | The ID of the card. The default is `net0` for the first card. |
| <a id="property-mac"></a> `mac?` | `string` | The MAC address of the card. The default is a generated address. |
| <a id="property-ports-1"></a> `ports?` | `string`[] | The ports of the host that forward to the guest, if the backend is `user`. `8080:80` forwards port 8080 of the host's loopback address to port 80 of the guest. `0.0.0.0:8080:80` accepts connections on every IPv4 address of the host, and on macOS also on every IPv6 address. `udp:5353:53` forwards UDP. Not available together with `socket`, because the program at the socket publishes the ports. |
| <a id="property-queues-1"></a> `queues?` | `number` | The number of queue pairs, each with a queue for either direction. With several pairs, the vCPUs of the guest send and receive in parallel, and the threads of `io.workers` serve them. Linux uses at most one for each vCPU. Not available for the backend `user`, and a device of the backend `tap` must have the flag `multi_queue`. All pairs share the rate limits. |
| <a id="property-rate_limit_group-3"></a> `rate_limit_group?` | `string` \| `null` | The name of the entry of `rate_limits` that the card shares with other devices, for both directions together. That limit applies in addition to those of the card. |
| <a id="property-reach-1"></a> `reach?` | `string`[] \| `null` | The destinations that the guest may reach. Not available for the backend `tap`. An empty list allows none, and without a list the guest can reach everything. `internet` allows all addresses outside private networks, `dns` the name server that Kiln gives to the guest, which `internet` includes. `github.com` and `*.github.com` allow the public addresses of a domain name and of its subdomains, and looking them up. Any other entry is an address or a network, such as `10.0.0.0/8`. A protocol and ports can restrict an entry, as in `tcp:10.0.0.5:5432`. The guest can always answer the host. The list can be changed while the VM runs. |
| <a id="property-receive_rate_limit-1"></a> `receive_rate_limit?` | [`RateLimitSpec`](#ratelimitspec) \| `null` | The rate limit for frames to the guest. The host drops frames if too many are waiting. |
| <a id="property-send_rate_limit-1"></a> `send_rate_limit?` | [`RateLimitSpec`](#ratelimitspec) \| `null` | The rate limit for frames from the guest. Frames over the limit wait in the guest's queue. |
| <a id="property-socket-4"></a> `socket?` | `string` \| `null` | The Unix socket of a running `passt` or of another program with the same protocol, if the backend is `user`. Kiln connects to it once for each start of the VM. The default is a new `passt` process, which Kiln starts. A socket requires Linux. |
| <a id="property-tap-1"></a> `tap?` | `string` \| `null` | The name of the tap device, if the backend is `tap`. |
| <a id="property-vhost-1"></a> `vhost?` | `boolean` | Whether the host kernel serves the queues, with vhost-net. Round trips then take less time, and the guest sends faster over TCP, but transfers fewer small packets per second. Requires `/dev/vhost-net` and the backend `tap`. Not available together with rate limits for the card, `metadata` or `memory.max`. |

***

### NetworkUpdate

Changes to a network card.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-reach-2"></a> `reach?` | `string`[] \| `null` | The new list of destinations that the guest may reach, if Kiln created the network. The list also applies to existing connections. `["everything"]` removes the restriction. |
| <a id="property-receive_rate_limit-2"></a> `receive_rate_limit?` | [`RateLimitSpec`](#ratelimitspec) \| `null` | The new rate limit for frames to the guest. An empty limit removes it. |
| <a id="property-send_rate_limit-2"></a> `send_rate_limit?` | [`RateLimitSpec`](#ratelimitspec) \| `null` | The new rate limit for frames from the guest. An empty limit removes it. |

***

### NewAutomaticNetwork

A network that the program `kiln` creates outside the process of the VM.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-create"></a> `create` | `true` | The program needs the privileges for a network with the backend `automatic`. |
| <a id="property-queues-2"></a> `queues?` | `number` | The number of queue pairs, which must equal that of the network card. The default is that of the spec, or 1 for a restore. |

***

### PmemOverrides

The changed host side of a pmem device.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-path-2"></a> `path?` | `string` \| `null` | The path of the image or block device. Its size and contents must be the same as at the time of the snapshot. |
| <a id="property-rate_limit-3"></a> `rate_limit?` | [`RateLimitSpec`](#ratelimitspec) \| `null` | The rate limit for syncs of the image. An empty limit removes it. |

***

### PmemSpec

An image file or block device that the guest accesses as persistent memory, without a copy in its
own page cache if it mounts the file system with `dax`.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-id-4"></a> `id?` | `string` \| `null` | The ID of the device. The default is `pmem0` for the first device. |
| <a id="property-path-3"></a> `path` | `string` | The path of the raw image or block device. If it is writable, its size must be a multiple of 2 MiB. |
| <a id="property-rate_limit-4"></a> `rate_limit?` | [`RateLimitSpec`](#ratelimitspec) \| `null` | The rate limit for syncs of the image: only `operations` and `operations_burst`. Reads and writes cannot be limited, because the guest accesses the memory directly. |
| <a id="property-read_only-1"></a> `read_only?` | `boolean` | Whether the guest can only read. Any number of VMs can then use the same image, and share its pages in the memory of the host. A writable image belongs to one VM. |

***

### PmemUpdate

Changes to a pmem device.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-rate_limit-5"></a> `rate_limit?` | [`RateLimitSpec`](#ratelimitspec) \| `null` | The new rate limit for syncs of the image: only `operations` and `operations_burst`. An empty limit removes it. |

***

### Problem

The cause of an error, and how to fix it.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-code-1"></a> `code` | `string` | The error code, such as `KILN-E0201`. A code never changes its meaning. |
| <a id="property-detail"></a> `detail` | `string` | What failed, and why. |
| <a id="property-fix"></a> `fix?` | `string` \| `null` | How to fix this instance of the error, if there is more to say than in the documentation of the code. |
| <a id="property-pointer"></a> `pointer?` | `string` \| `null` | The invalid field of the request, as a JSON Pointer. |
| <a id="property-status"></a> `status` | `number` | The HTTP status. |
| <a id="property-title"></a> `title` | `string` | A short description of the code. |
| <a id="property-type"></a> `type` | `string` | The URL of the documentation of the code. |

***

### RateLimitSpec

A rate limit for a device or a group of devices. Requests over the limit wait.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-bandwidth"></a> `bandwidth?` | `string` | The number of bytes per second. The default is unlimited. |
| <a id="property-bandwidth_burst"></a> `bandwidth_burst?` | `string` | The number of bytes allowed at once after a period below the limit. The default is the amount for 100 ms. |
| <a id="property-operations"></a> `operations?` | `number` \| `null` | The number of disk requests or network frames per second, of any size. The default is unlimited. |
| <a id="property-operations_burst"></a> `operations_burst?` | `number` \| `null` | The number of operations allowed at once after a period below the limit. The default is the amount for 100 ms. |

***

### ReceiveVm

A request to receive a VM from another process.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-overrides-1"></a> `overrides?` | [`SpecOverrides`](#specoverrides) | Changes of the host resources in the spec of the VM, such as the paths of its sockets. |

***

### RequestOptions

The options of every request.

#### Extended by

- [`CopyOutOptions`](#copyoutoptions)
- [`StartOptions`](#startoptions)
- [`WriteFileOptions`](#writefileoptions)
- [`CreateOptions`](#createoptions)
- [`EventsOptions`](#eventsoptions)
- [`ForkOptions`](#forkoptions)
- [`MigrationOptions`](#migrationoptions)
- [`SnapshotOptions`](#snapshotoptions)

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-signal-1"></a> `signal?` | `AbortSignal` | Ends the request. It rejects with the reason of the signal. |

***

### RestoreOptions

The options of [Client.restore](#restore).

#### Extends

- [`CreateOptions`](#createoptions)

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-clock"></a> `clock?` | [`SavedClock`](#savedclock) | Whether time has passed for the guest since the snapshot. The default is `catch-up`. |
| <a id="property-diskserver"></a> `diskServer?` | [`LayerServerSpec`](#layerserverspec) | A disk server, from which the disks in the snapshot and its parents are read on demand. The directories then need not contain the files of the disks. The file of the disk `root` in the snapshot `ID` is the image `ID/disk-root`. The VM and its later snapshots need these images as long as they exist. |
| <a id="property-files"></a> `files?` | `Readonly`\<`Record`\<`string`, `string`\>\> | Open files of this process in place of files of the snapshot and its parents, for example if the user of the Kiln process cannot read these. Each key is the path of a file in one of the directories, such as `/snapshots/web/memory`, and each value is an open file, such as `/dev/fd/5`. The files must be regular ones that are open for reading only. Kiln opens all other files of the snapshots by their paths. |
| <a id="property-load"></a> `load?` | [`MemoryLoad`](#memoryload) | When the memory is read. With `lazy`, the default, the guest runs at once, and the snapshot must not change for as long as the VM exists. |
| <a id="property-memoryserver"></a> `memoryServer?` | `string` | The socket of a memory server, which supplies the memory. `/dev/fd/N` is an open connection of this process to the server. The directory then needs only the file `state`. |
| <a id="property-memorytimeoutms"></a> `memoryTimeoutMs?` | `number` | How long the memory server may take to supply memory that the guest waits for, in milliseconds. The VM ends after that. The default is a minute. |
| <a id="property-overrides-2"></a> `overrides?` | [`SpecOverrides`](#specoverrides) | The resources of the host that differ from those of the saved VM. |
| <a id="property-parents"></a> `parents?` | readonly `string`[] | The directories of the snapshots that an incremental snapshot builds on, up to a full one, in any order. `/dev/fd/N` is an open directory of this process. |
| <a id="property-paused-1"></a> `paused?` | `boolean` | Whether the VM stays paused until [Client.resume](#resume). |

***

### RunOptions

The options of [Agent.run](#run).

#### Extends

- `Omit`\<[`StartOptions`](#startoptions), `"terminal"` \| `"maxOutput"`\>

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-check"></a> `check?` | `boolean` | Whether to reject with a [CommandError](#commanderror) if the command fails. |
| <a id="property-encoding"></a> `encoding?` | `"buffer"` \| `"utf8"` | Whether the output is text in UTF-8, the default, or a `Buffer`. |
| <a id="property-input"></a> `input?` | `string` \| `Uint8Array`\<`ArrayBufferLike`\> | The standard input. |
| <a id="property-maxoutput"></a> `maxOutput?` | `number` | The maximum size in bytes of the standard output and the standard error together, which are kept in memory. If the command writes more, it is killed, and [Agent.run](#run) rejects with an [OutputTooLargeError](#outputtoolargeerror), which contains the first part. The default is 16 MiB. `Infinity` means no limit. |

***

### SerialOverrides

The changed destination of a serial port's output. An `output` replaces all settings of the saved
VM.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-keep"></a> `keep?` | `string` | How much of the newest output a file keeps. |
| <a id="property-output"></a> `output?` | [`SerialOutput`](#serialoutput) \| `null` | The destination of the guest's output. |
| <a id="property-path-4"></a> `path?` | `string` \| `null` | The path of the file or FIFO. |
| <a id="property-rate_limit-6"></a> `rate_limit?` | [`RateLimitSpec`](#ratelimitspec) \| `null` | The rate limit of the guest's output. |

***

### SerialSpec

The serial port of a VM.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-keep-1"></a> `keep?` | `string` | How much of the newest output a file keeps. The default is all output, except for the log of a background VM, which keeps 4 MiB. |
| <a id="property-output-1"></a> `output?` | [`SerialOutput`](#serialoutput) | The destination of the guest's output. |
| <a id="property-path-5"></a> `path?` | `string` \| `null` | The path of the file or FIFO, if `output` is `file` or `fifo`. |
| <a id="property-rate_limit-7"></a> `rate_limit?` | [`RateLimitSpec`](#ratelimitspec) \| `null` | The rate limit of the guest's output, of which only `bandwidth` applies. The guest never waits: the oldest output over the limit is dropped. |

***

### SerialUpdate

Changes to the serial port.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-rate_limit-8"></a> `rate_limit?` | [`RateLimitSpec`](#ratelimitspec) \| `null` | The new rate limit of the guest's output. An empty limit removes it. |

***

### ShareOverrides

The host side of a shared directory.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-path-6"></a> `path?` | `string` \| `null` | The directory on the host. The guest expects the files that it has open to exist here under the same names. |

***

### ShareSpec

A host directory that the guest can mount over virtio-fs.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-extended_attributes"></a> `extended_attributes?` | `boolean` | Whether the guest can use extended attributes, for example for file capabilities or an overlay file system. The guest then sends more requests, which makes writes to many small files slower. |
| <a id="property-path-7"></a> `path` | `string` | The directory on the host. Forks and restored VMs share the same directory, not a copy. |
| <a id="property-read_only-2"></a> `read_only?` | `boolean` | Whether the guest can only read the files. |
| <a id="property-tag"></a> `tag?` | `string` \| `null` | The name by which the guest mounts the directory, as in `mount -t virtiofs share0 /mnt`: at most 36 letters, digits, `-`, `_` and `.`. The default is `share0` for the first share. |

***

### Snapshot

A completed snapshot.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-architecture-1"></a> `architecture` | `string` | The architecture of the guest. |
| <a id="property-created"></a> `created` | `string` | The time of creation, in UTC, in the format of RFC 3339. |
| <a id="property-disks-1"></a> `disks?` | `string`[] | The IDs of the disks in the snapshot. |
| <a id="property-id-5"></a> `id` | `string` | The unique ID of the snapshot. |
| <a id="property-kiln"></a> `kiln` | `string` | The version of Kiln that wrote the snapshot. |
| <a id="property-memory_size"></a> `memory_size` | `string` | The length of the guest memory in the snapshot. For a VM with a `memory.max`, it includes the range for more memory, which is a multiple of 2GiB. It can therefore exceed the maximum, but the unused part takes no disk space. |
| <a id="property-parent"></a> `parent?` | `string` \| `null` | The ID of the parent, if the snapshot is incremental. |

***

### SnapshotFormats

The supported versions of the snapshot format.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-reads"></a> `reads` | `number`[] | The versions that this Kiln reads. |
| <a id="property-writes"></a> `writes` | `number` | The version that this Kiln writes. |

***

### SnapshotOptions

The options of [Client.snapshot](#snapshot) and [Client.streamSnapshot](#streamsnapshot).

#### Extends

- [`RequestOptions`](#requestoptions)

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-changessince"></a> `changesSince?` | `string` | The ID of the last snapshot of the VM, or of the one that it was restored from. The new snapshot contains only the changes since then. This requires `memory.track_changes` in the spec. |
| <a id="property-withdisks"></a> `withDisks?` | `boolean` | Whether to include what the guest wrote to all disks with an overlay, so that the VM can be restored while this one continues. By default only disks with a temporary overlay are included. |

***

### SpecOverrides

Host resources that differ from those of the saved VM. The fields are those of the spec whose
change is invisible to the guest. Devices are keyed by ID.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-balloon"></a> `balloon?` | [`BalloonOverrides`](#balloonoverrides) \| `null` | The balloon. |
| <a id="property-boot"></a> `boot?` | [`BootOverrides`](#bootoverrides) | The boot images for when the VM starts again. |
| <a id="property-disks-2"></a> `disks?` | `Record`\<`string`, [`DiskOverrides`](#diskoverrides)\> | The disks, keyed by ID. |
| <a id="property-io"></a> `io?` | [`IoOverrides`](#iooverrides) | The I/O threads. |
| <a id="property-lifecycle"></a> `lifecycle?` | [`LifecycleOverrides`](#lifecycleoverrides) | The reactions to lifecycle events of the VM. |
| <a id="property-memory"></a> `memory?` | [`MemoryOverrides`](#memoryoverrides) | The settings of guest memory. |
| <a id="property-metadata-1"></a> `metadata?` | `Record`\<`string`, `unknown`\> \| `null` | The metadata document, replacing that of the saved VM. |
| <a id="property-name-2"></a> `name?` | `string` \| `null` | The name of the VM. |
| <a id="property-networks-2"></a> `networks?` | `Record`\<`string`, [`NetworkOverrides`](#networkoverrides)\> | The network cards, keyed by ID. |
| <a id="property-pmem"></a> `pmem?` | `Record`\<`string`, [`PmemOverrides`](#pmemoverrides)\> | The pmem devices, keyed by ID. |
| <a id="property-rate_limits"></a> `rate_limits?` | `Record`\<`string`, [`RateLimitSpec`](#ratelimitspec)\> | Shared rate limits, keyed by name. They are added to those of the saved VM, or replace the ones with the same name. An empty limit limits nothing. |
| <a id="property-serial"></a> `serial?` | [`SerialOverrides`](#serialoverrides) | The serial port. |
| <a id="property-shares"></a> `shares?` | `Record`\<`string`, [`ShareOverrides`](#shareoverrides)\> | The shared host directories, keyed by tag. |
| <a id="property-vhost_user"></a> `vhost_user?` | `Record`\<`string`, [`VhostUserOverrides`](#vhostuseroverrides)\> | The vhost-user devices, keyed by ID. |
| <a id="property-vsock-2"></a> `vsock?` | [`VsockOverrides`](#vsockoverrides) \| `null` | The vsock device. |

***

### StartOptions

The options of [Agent.start](#start).

#### Extends

- [`RequestOptions`](#requestoptions)

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-cwd-1"></a> `cwd?` | `string` | The working directory. The default is the home directory of the user. |
| <a id="property-env-1"></a> `env?` | `Record`\<`string`, `string`\> | Environment variables in addition to `PATH`, `HOME`, `USER`, `LOGNAME` and `TERM`, which the agent sets. |
| <a id="property-maxoutput-1"></a> `maxOutput?` | `number` | The maximum size in bytes of the standard output and the standard error together. If the command writes more, it is killed, and [Command.wait](#wait-1) rejects with an [OutputTooLargeError](#outputtoolargeerror). By default, the output is unlimited. |
| <a id="property-terminal"></a> `terminal?` | [`TerminalSize`](#terminalsize) | The size of a terminal for the command. By default it has none. |
| <a id="property-user-1"></a> `user?` | `string` | The user in the guest: a name or an ID, optionally with a group, such as `1000:1000`. The default is root. |

***

### Stop

How a VM stopped.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-exit_code"></a> `exit_code?` | `number` \| `null` | The exit code of the program, if the VM was started from a container image and its program has ended. For a program that a signal terminated, it is 128 plus the number of the signal. |
| <a id="property-problem-1"></a> `problem?` | [`Problem`](#problem) \| `null` | The error, if there was one. |
| <a id="property-reason"></a> `reason` | [`StopReason`](#stopreason) | The reason. |

***

### TerminalSize

The size of a terminal, in characters.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-columns"></a> `columns` | `number` | The number of characters in a line. |
| <a id="property-rows"></a> `rows` | `number` | The number of lines. |

***

### TokenCredentials

The credentials of a client for a gateway that identifies its clients by access tokens.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-hostauthority-1"></a> `hostAuthority?` | `string` | The path of the certificates of the authorities that sign the certificate of the gateway. The client then trusts no other authority. Without this path, the client trusts the authorities that Node.js trusts by default. |
| <a id="property-token"></a> `token` | `string` | The access token, which the client sends as a bearer token (RFC 6750). White space at both ends is ignored, so the content of a file can be used unchanged. |

***

### UpdateVm

Changes to a running VM. The fields are those of the spec, which has the new values from then on,
except the size of a disk. Absent fields remain unchanged.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-balloon-1"></a> `balloon?` | [`BalloonOverrides`](#balloonoverrides) \| `null` | The balloon. |
| <a id="property-cpu"></a> `cpu?` | [`CpuUpdate`](#cpuupdate) \| `null` | The vCPUs. |
| <a id="property-disks-3"></a> `disks?` | `Record`\<`string`, [`DiskUpdate`](#diskupdate)\> | The disks, keyed by ID. |
| <a id="property-lifecycle-1"></a> `lifecycle?` | [`LifecycleUpdate`](#lifecycleupdate) \| `null` | The reactions to lifecycle events. |
| <a id="property-memory-1"></a> `memory?` | [`MemoryUpdate`](#memoryupdate) \| `null` | The memory. |
| <a id="property-metadata-2"></a> `metadata?` | `Record`\<`string`, `unknown`\> \| `null` | The new metadata document, which replaces the previous one. The spec must have had `metadata` when the VM was created, which can have been empty. |
| <a id="property-networks-3"></a> `networks?` | `Record`\<`string`, [`NetworkUpdate`](#networkupdate)\> | The network cards, keyed by ID. |
| <a id="property-pmem-1"></a> `pmem?` | `Record`\<`string`, [`PmemUpdate`](#pmemupdate)\> | The pmem devices, keyed by ID. |
| <a id="property-rate_limits-1"></a> `rate_limits?` | `Record`\<`string`, [`RateLimitSpec`](#ratelimitspec)\> | The shared rate limits, keyed by name. |
| <a id="property-serial-1"></a> `serial?` | [`SerialUpdate`](#serialupdate) \| `null` | The serial port. |

***

### Version

The version and the capabilities of a Kiln process.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-api"></a> `api` | `string` | The version of the API. The major number is that in the paths, and the minor number increases with each addition. |
| <a id="property-features-1"></a> `features` | `string`[] | The features that VMs can use on this host. Empty if the host cannot run VMs. |
| <a id="property-launch_id"></a> `launch_id?` | `string` \| `null` | The ID that the option `--launch-id` gave to this process. A client that starts a process recognises it by this ID. Another process can serve at the same socket instead. |
| <a id="property-memory_protocol"></a> `memory_protocol?` | `number`[] | The supported versions of the memory server protocol. |
| <a id="property-snapshot_format"></a> `snapshot_format` | [`SnapshotFormats`](#snapshotformats) | The supported versions of the snapshot format. |
| <a id="property-version"></a> `version` | `string` | The version of Kiln. |

***

### VhostUserOverrides

The host side of a vhost-user device.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-socket-5"></a> `socket?` | `string` \| `null` | The path of the Unix socket on which the back end listens. The back end must provide the same device as at the time of the snapshot. |

***

### VhostUserSpec

A virtio device that another process implements, the back end. Kiln connects to it over the
vhost-user protocol. The back end has access to the whole memory of the guest.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-id-6"></a> `id?` | `string` \| `null` | The ID of the device. The default is `vhost0` for the first device. |
| <a id="property-mac-1"></a> `mac?` | `string` | The MAC address of a device of the type `network`. The default is a generated address. |
| <a id="property-queue_size"></a> `queue_size?` | `number` | The maximum number of descriptors in each queue: a power of two from 16 to 1024. |
| <a id="property-queues-3"></a> `queues?` | `number` \| `null` | The number of queues, including those that are not for requests. The default is the minimum for the type. Only `block`, `network`, `file-system` and `scsi` support more. A `network` device has two queues for each queue pair. Its control queue, which Kiln serves, is not included. |
| <a id="property-socket-6"></a> `socket` | `string` | The path of the Unix socket on which the back end listens. The back end must be running before the VM is created or the device is added, and can be restarted while the VM runs. |
| <a id="property-type-1"></a> `type` | [`VhostUserType`](#vhostusertype) | The device type. |

***

### Vm

A VM.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-addresses"></a> `addresses?` | `Record`\<`string`, `string`\> | The addresses at which the host reaches the guest, keyed by the ID of the network card. Only networks created by Kiln have one. The guest itself has a different address. |
| <a id="property-cpu-1"></a> `cpu?` | [`VmCpu`](#vmcpu) \| `null` | The vCPUs of the guest. Absent if the VM is stopped. |
| <a id="property-deadline-3"></a> `deadline?` | [`VmDeadline`](#vmdeadline) \| `null` | The deadline of the VM, if it has one. |
| <a id="property-disks-4"></a> `disks?` | `Record`\<`string`, [`VmDisk`](#vmdisk)\> | The disks, keyed by ID. |
| <a id="property-lost_writes"></a> `lost_writes?` | `Record`\<`string`, [`Problem`](#problem)\> | The removed disks whose overlays lack writes that the guest had not flushed, because the host could not write them. Each ID has the error. A disk is no longer included after a device with its ID was added. |
| <a id="property-memory-2"></a> `memory?` | [`VmMemory`](#vmmemory) \| `null` | The memory of the guest. Absent if the VM is stopped. |
| <a id="property-name-3"></a> `name` | `string` | The name of the VM. |
| <a id="property-panicked"></a> `panicked?` | `boolean` | Whether the guest kernel has panicked since its boot. A panicked guest can still run, for example to save a crash dump, or stay halted. False if the VM is stopped, because `stop` then contains the cause. |
| <a id="property-process-2"></a> `process` | [`HostProcess`](#hostprocess) | The process that runs the VM. |
| <a id="property-spec"></a> `spec` | [`VmSpec`](#vmspec) | The spec, with all defaults filled in. |
| <a id="property-state"></a> `state` | [`VmState`](#vmstate) | The state of the VM. |
| <a id="property-stop"></a> `stop?` | [`Stop`](#stop-1) \| `null` | How the VM stopped. Present only if it is stopped. |

***

### VmCpu

The current state of a guest's vCPUs.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-count-2"></a> `count` | `number` | The number of vCPUs that the guest may use. It exceeds that in the spec until the guest has released the other vCPUs. |

***

### VmDeadline

The current state of the deadline of a VM.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-time_left_ms"></a> `time_left_ms` | `number` | The remaining time in milliseconds. If it is zero, the deadline has passed, and the VM cannot run until a client extends or removes the deadline. |

***

### VmDisk

The current state of a disk.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-size-7"></a> `size` | `string` | The current size of the disk. |

***

### VmMemory

The current state of a guest's memory.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-missing"></a> `missing?` | `string` | The amount of memory that has not been loaded yet, if any. |
| <a id="property-size-8"></a> `size?` | `string` | The current memory size. It differs from that in the spec until the guest has completed a resize. |
| <a id="property-state-1"></a> `state` | [`MemoryState`](#memorystate) | Whether all memory is present, and what the VM depends on. |

***

### VmSpec

The description of a virtual machine.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-balloon-2"></a> `balloon?` | [`BalloonSpec`](#balloonspec) \| `null` | The balloon, through which the guest returns memory to the host. Without it, the guest returns none. |
| <a id="property-boot-1"></a> `boot?` | [`BootSpec`](#bootspec) | The boot images and the kernel command line. |
| <a id="property-cpu-2"></a> `cpu?` | [`CpuSpec`](#cpuspec) | The vCPUs. |
| <a id="property-disks-5"></a> `disks?` | [`DiskSpec`](#diskspec)[] | The disks. The first is `/dev/vda` in Linux. |
| <a id="property-host_devices"></a> `host_devices?` | [`HostDeviceSpec`](#hostdevicespec)[] | The PCI devices of the host that the guest uses with its own drivers. |
| <a id="property-io-1"></a> `io?` | [`IoSpec`](#iospec) | The I/O threads. |
| <a id="property-lifecycle-2"></a> `lifecycle?` | [`LifecycleSpec`](#lifecyclespec) | The reactions to lifecycle events of the VM. |
| <a id="property-memory-3"></a> `memory?` | [`MemorySpec`](#memoryspec) | The memory. |
| <a id="property-metadata-3"></a> `metadata?` | `Record`\<`string`, `unknown`\> \| `null` | The document that the guest can read over HTTP at 169.254.169.254: any JSON object of at most 64 KiB. It can be empty, and be set while the VM runs. Without this, Kiln serves nothing at that address. |
| <a id="property-name-4"></a> `name?` | `string` \| `null` | The name of the VM: at most 63 letters, digits, `-`, `_` and `.`. The default is a generated name. |
| <a id="property-networks-4"></a> `networks?` | [`NetworkSpec`](#networkspec)[] | The network cards. |
| <a id="property-pmem-2"></a> `pmem?` | [`PmemSpec`](#pmemspec)[] | The images that the guest accesses as persistent memory, over virtio-pmem. |
| <a id="property-rate_limits-2"></a> `rate_limits?` | `Record`\<`string`, [`RateLimitSpec`](#ratelimitspec)\> | Shared rate limits, keyed by the name that devices give in `rate_limit_group`. |
| <a id="property-serial-2"></a> `serial?` | [`SerialSpec`](#serialspec) | The serial port, which is the console. |
| <a id="property-shares-1"></a> `shares?` | [`ShareSpec`](#sharespec)[] | The shared host directories, which the guest mounts over virtio-fs. |
| <a id="property-vhost_user-1"></a> `vhost_user?` | [`VhostUserSpec`](#vhostuserspec)[] | The virtio devices that other processes implement, over the vhost-user protocol. |
| <a id="property-vsock-3"></a> `vsock?` | [`VsockSpec`](#vsockspec) \| `null` | The vsock device, for connections between the guest and programs on the host. |

***

### VsockOverrides

The changed host side of the vsock device.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-cid-1"></a> `cid?` | `number` \| `null` | The CID of the guest. The guest is notified of the change. |
| <a id="property-host_ports"></a> `host_ports?` | `Record`\<`string`, `string`\> \| `null` | The host sockets that the guest can connect to, keyed by port, replacing all previous ones. |
| <a id="property-socket-7"></a> `socket?` | `string` \| `null` | The path of the Unix socket for connections to the guest. |

***

### VsockSpec

A vsock device, for connections between the guest and programs on the host.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-cid-2"></a> `cid?` | `number` | The CID of the guest. |
| <a id="property-host_ports-1"></a> `host_ports?` | `Record`\<`string`, `string`\> | The host sockets that the guest can connect to, keyed by port. |
| <a id="property-socket-8"></a> `socket?` | `string` | The path of the Unix socket for connections to the guest, which Kiln creates. |

***

### WorkingSet

The memory that a VM has used since it was restored.

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-read_size"></a> `read_size` | `string` | The amount of memory that was only read. |
| <a id="property-snapshot"></a> `snapshot` | `string` | The `id` of the snapshot that the VM was restored from. |
| <a id="property-written_size"></a> `written_size` | `string` | The amount of memory that was written. |

***

### WriteFileOptions

The options of [Agent.writeFile](#writefile).

#### Extends

- [`RequestOptions`](#requestoptions)

#### Properties

| Property | Type | Description |
| ------ | ------ | ------ |
| <a id="property-mode"></a> `mode?` | `number` | The permissions of the file. The default is `0o644`. The umask of the guest agent, usually `0o022`, removes some of them. |

## Type Aliases

### ChildNetwork

> **ChildNetwork** = (\{ `tap`: `string`; \} \| \{ `device`: `number`; `mtu`: `number`; `otherQueues?`: `number`[]; `tap?`: `string`; `vhost?`: `number`[]; \} \| \{ `create`: `true`; \}) & `object`

The network that a network card of a child is connected to.

The guest keeps its addresses, so this must be another network than that of its parent.

#### Type Declaration

| Name | Type | Description |
| ------ | ------ | ------ |
| `address?` | `string` | The address at which the host reaches the guest there, if there is one. |
| `ports?` | `string`[] | The ports of the host that passt forwards to the guest of the child. |
| `rules?` | `number` | The descriptor of a file that stays open for as long as the child has the network, such as the socket that owns the packet rules of the host. |

***

### CpuArchitecture

> **CpuArchitecture** = `"x86-64"` \| `"aarch64"`

A processor architecture.

- `"x86-64"`: The 64-bit architecture of Intel and AMD.
- `"aarch64"`: The 64-bit architecture of Arm.

***

### CpuLevel

> **CpuLevel** = `"x86-64-v2"` \| `"x86-64-v3"` \| `"x86-64-v4"`

A microarchitecture level of x86-64.

- `"x86-64-v2"`: SSE4.2 and POPCNT: processors since about 2009.
- `"x86-64-v3"`: AVX2, BMI and FMA: Intel since Haswell, AMD since Zen.
- `"x86-64-v4"`: AVX-512: Intel servers since Skylake, AMD since Zen 4.

***

### CpuVendor

> **CpuVendor** = `"intel"` \| `"amd"`

A processor vendor.

- `"intel"`: Intel, and vendors whose processors use the same feature flags.
- `"amd"`: AMD, and Hygon, whose processors are based on AMD's.

***

### DeadlineAction

> **DeadlineAction** = `"pause"` \| `"stop"`

What happens to a VM whose deadline passes. In both cases, the VM cannot run again until a client
extends or removes the deadline.

- `"pause"`: The VM is paused.
- `"stop"`: The VM is killed.

***

### DiskFormat

> **DiskFormat** = `"raw"` \| `"qcow2"` \| `"vhd"` \| `"vhdx"` \| `"vmdk"`

The image format of a disk.

- `"raw"`: The content of the disk, byte for byte.
- `"qcow2"`: The format of QEMU, in version 2 or 3.
- `"vhd"`: The format of Virtual PC, older versions of Hyper-V, and Azure.
- `"vhdx"`: The format of Hyper-V.
- `"vmdk"`: The format of `VMware`.

***

### ErrorCode

> **ErrorCode** = *typeof* [`ErrorCode`](#errorcode-1)\[keyof *typeof* [`ErrorCode`](#errorcode-1)\]

One of the error codes.

***

### Event

> **Event** = `object` & (\{ `type`: `"created"`; \} \| \{ `type`: `"started"`; \} \| \{ `type`: `"paused"`; \} \| \{ `type`: `"resumed"`; \} \| \{ `type`: `"memory-restored"`; \} \| \{ `size`: `string`; `type`: `"memory-resized"`; \} \| \{ `count`: `number`; `type`: `"vcpus-resized"`; \} \| \{ `size`: `string`; `snapshot`: `string`; `type`: `"snapshot-progress"`; `written`: `string`; \} \| \{ `disk`: `string`; `type`: `"disk-added"`; \} \| \{ `disk`: `string`; `type`: `"disk-removed"`; \} \| \{ `network`: `string`; `type`: `"network-added"`; \} \| \{ `network`: `string`; `type`: `"network-removed"`; \} \| \{ `share`: `string`; `type`: `"share-added"`; \} \| \{ `share`: `string`; `type`: `"share-removed"`; \} \| \{ `type`: `"vhost-user-added"`; `vhost_user`: `string`; \} \| \{ `type`: `"vhost-user-removed"`; `vhost_user`: `string`; \} \| \{ `pmem`: `string`; `type`: `"pmem-added"`; \} \| \{ `pmem`: `string`; `type`: `"pmem-removed"`; \} \| \{ `host_device`: `string`; `type`: `"host-device-added"`; \} \| \{ `host_device`: `string`; `type`: `"host-device-removed"`; \} \| \{ `type`: `"shutdown-requested"`; \} \| \{ `type`: `"panicked"`; \} \| \{ `type`: `"rebooted"`; \} \| \{ `type`: `"deadline-passed"`; \} \| \{ `stop`: [`Stop`](#stop-1); `type`: `"stopped"`; \} \| \{ `type`: `"missed"`; \})

An event in the life of a VM.

#### Type Declaration

| Name | Type | Description |
| ------ | ------ | ------ |
| `id` | `number` | The number of the event. Numbers increase, also across processes of the same VM. |
| `time` | `string` | The time of the event, in UTC, in the format of RFC 3339. |

***

### HugePages

> **HugePages** = `"transparent"` \| `"off"` \| `"reserved-2MiB"` \| `"reserved-1GiB"`

The pages of the host that contain guest memory.

- `"transparent"`: Huge pages of 2 MiB if the host has free ones, and otherwise pages of 4 KiB.
- `"off"`: Pages of 4 KiB. An idle guest needs less memory of the host, but every guest is
  slower.
- `"reserved-2MiB"`: Pages of 2 MiB that the administrator has reserved (`vm.nr_hugepages`). The
  host sets all memory of the VM aside until the VM is removed.
- `"reserved-1GiB"`: Like `reserved-2MiB`, with pages of 1 GiB.

***

### MemoryLoad

> **MemoryLoad** = `"lazy"` \| `"eager"`

When the memory of a snapshot is read.

- `"lazy"`: Each page is read when the guest first accesses it, so the guest runs at once. The
  snapshot must not change while the VM exists.
- `"eager"`: All memory is read before the guest runs. The snapshot can then be removed.

***

### MemoryState

> **MemoryState** = `"resident"` \| `"mapped"` \| `"restoring"`

Whether all memory of the guest is present.

- `"resident"`: All memory is present, and the VM does not depend on a snapshot.
- `"mapped"`: All memory is present, but pages that the guest has not written to are mapped from
  the snapshot files, which must not change.
- `"restoring"`: Some memory has not been loaded yet from the snapshot files or the memory
  server.

***

### NetworkBackend

> **NetworkBackend** = `"tap"` \| `"automatic"` \| `"user"`

The host side of a network card.

- `"tap"`: An existing tap device.
- `"automatic"`: A network that Kiln creates, and removes with the VM. The guest can reach
  whatever the host can, but no other VM in such a network. Only the host can reach the guest.
- `"user"`: A userspace network stack, `passt`, or `gvproxy` on macOS. Kiln starts it, and it
  ends with the VM. On Linux, it can also already run at `socket`. It requires no privileges. The
  host reaches only the published `ports` of the guest.

***

### OnDiskTimeout

> **OnDiskTimeout** = `"fail"` \| `"stop"`

The action if a read exceeds the timeout of a disk server.

- `"fail"`: The read fails with an I/O error. Many file systems become read-only in this case.
- `"stop"`: The VM stops. The guest never sees an error.

***

### OnPanic

> **OnPanic** = `"continue"` \| `"stop"`

The reaction to a panic of the guest kernel.

- `"continue"`: The guest continues. Its kernel can save a crash dump, and then reboots or halts.
  The VM of a halted guest keeps running.
- `"stop"`: The VM stops at once.

***

### OnReboot

> **OnReboot** = `"stop"` \| `"restart"`

The reaction to a reboot of the guest.

- `"stop"`: The VM stops. By default, a kernel panic also causes a reboot.
- `"restart"`: The VM continues to run, and the guest boots again.

***

### OnStop

> **OnStop** = `"exit"` \| `"stay"`

What the process of a VM does after the VM has stopped, for any reason.

- `"exit"`: The process exits. Its exit code and last message give the reason.
- `"stay"`: The process continues to serve the API, which gives the reason, until the VM is
  deleted.

***

### Overlay

> **Overlay** = \{ `path`: `string`; \} \| \{ `temporaryDirectory`: `string`; \}

A new overlay for a disk. It receives what the guest writes after the fork.

#### Union Members

##### Type Literal

\{ `path`: `string`; \}

| Name | Type | Description |
| ------ | ------ | ------ |
| `path` | `string` | The path of a file that does not exist yet. |

***

##### Type Literal

\{ `temporaryDirectory`: `string`; \}

| Name | Type | Description |
| ------ | ------ | ------ |
| `temporaryDirectory` | `string` | The directory for an unnamed file, which is deleted with the VM. |

***

### SavedClock

> **SavedClock** = `"catch-up"` \| `"continue"`

The clocks of a guest after a restore.

- `"catch-up"`: The time since the snapshot has passed, as if the guest had been paused. The wall
  clock is correct, and due timers expire at once. On aarch64, at most 10 seconds pass, and the
  wall clock is behind by the rest.
- `"continue"`: No time has passed. Timers have the same time left as before, and the wall clock
  is behind until something in the guest sets it.

***

### SerialOutput

> **SerialOutput** = `"terminal"` \| `"file"` \| `"fifo"` \| `"none"`

The destination of a serial port's output.

- `"terminal"`: The standard output of Kiln. Its standard input is the input of the serial port.
- `"file"`: A file.
- `"fifo"`: A FIFO, which is created if it does not exist. The guest never waits for a reader:
  the oldest unread output is dropped.
- `"none"`: No destination.

***

### StopReason

> **StopReason** = `"powered-off"` \| `"rebooted"` \| `"crashed"` \| `"killed"` \| `"failed"` \| `"migrated"` \| `"deadline"`

Why a VM stopped.

- `"powered-off"`: The guest powered off.
- `"rebooted"`: The guest rebooted.
- `"crashed"`: The guest crashed.
- `"killed"`: A client or a signal killed the VM.
- `"failed"`: Kiln or the host failed.
- `"migrated"`: The VM was migrated to another process, which continues to run it.
- `"deadline"`: The deadline of the VM passed, and its action is `stop`.

***

### VhostUserType

> **VhostUserType** = `"block"` \| `"network"` \| `"file-system"` \| `"scsi"` \| `"entropy"` \| `"console"` \| `"sound"` \| `"i2c"` \| `"gpio"`

The type of a virtio device that another process implements.

- `"block"`: A disk, such as one of SPDK or `qemu-storage-daemon`.
- `"network"`: A network card, such as one of `passt`, DPDK or Open vSwitch.
- `"file-system"`: A file system, such as one of `virtiofsd`.
- `"scsi"`: A SCSI host bus adapter.
- `"entropy"`: An entropy source.
- `"console"`: A console.
- `"sound"`: A sound card.
- `"i2c"`: An I2C adapter.
- `"gpio"`: A GPIO controller.

***

### VmState

> **VmState** = `"created"` \| `"running"` \| `"paused"` \| `"stopped"`

The state of a VM.

- `"created"`: The VM has not run yet.
- `"running"`: The VM is running.
- `"paused"`: The VM is paused and can be resumed.
- `"stopped"`: The VM has stopped.

## Variables

### ErrorCode

> `const` **ErrorCode**: `object`

The codes of what can go wrong. A code never changes its meaning.

#### Type Declaration

| Name | Type | Default value | Description |
| ------ | ------ | ------ | ------ |
| <a id="property-accessdenied"></a> `AccessDenied` | `"KILN-E1005"` | `"KILN-E1005"` | The server of a remote VM refused the access token or the certificate of the client. |
| <a id="property-addressestooshort"></a> `AddressesTooShort` | `"KILN-E0430"` | `"KILN-E0430"` | The guest memory exceeds the physical addresses of the guest. |
| <a id="property-addressnotusable"></a> `AddressNotUsable` | `"KILN-E1001"` | `"KILN-E1001"` | Kiln cannot listen on an address. |
| <a id="property-agentnotreached"></a> `AgentNotReached` | `"KILN-E0904"` | `"KILN-E0904"` | The guest agent does not respond. |
| <a id="property-agentrefused"></a> `AgentRefused` | `"KILN-E0905"` | `"KILN-E0905"` | The guest agent cannot carry out the request. |
| <a id="property-agenttooold"></a> `AgentTooOld` | `"KILN-E0909"` | `"KILN-E0909"` | The guest agent is too old for the request. |
| <a id="property-ambiguousname"></a> `AmbiguousName` | `"KILN-E0304"` | `"KILN-E0304"` | A name prefix matches several VMs. |
| <a id="property-apisocketnotmade"></a> `ApiSocketNotMade` | `"KILN-E0106"` | `"KILN-E0106"` | The API socket cannot be created. |
| <a id="property-backendnotusable"></a> `BackEndNotUsable` | `"KILN-E0421"` | `"KILN-E0421"` | The back end of a vhost-user device cannot be reached, or does not support the device. |
| <a id="property-bootfilesnotfound"></a> `BootFilesNotFound` | `"KILN-E1105"` | `"KILN-E1105"` | The kernel or the guest agent for VMs from container images is not installed. |
| <a id="property-certificatenotusable"></a> `CertificateNotUsable` | `"KILN-E1002"` | `"KILN-E1002"` | A certificate or key cannot be used. |
| <a id="property-changesunknown"></a> `ChangesUnknown` | `"KILN-E0509"` | `"KILN-E0509"` | The changes since the parent of an incremental snapshot are unknown. |
| <a id="property-consolefull"></a> `ConsoleFull` | `"KILN-E0309"` | `"KILN-E0309"` | The console has the maximum number of clients. |
| <a id="property-consolenotopened"></a> `ConsoleNotOpened` | `"KILN-E0410"` | `"KILN-E0410"` | The console output file cannot be opened. |
| <a id="property-containerimageinuse"></a> `ContainerImageInUse` | `"KILN-E1104"` | `"KILN-E1104"` | A VM uses the disk of a container image. |
| <a id="property-containerimagenotfound"></a> `ContainerImageNotFound` | `"KILN-E1101"` | `"KILN-E1101"` | The store has no such container image. |
| <a id="property-containerimagenotusable"></a> `ContainerImageNotUsable` | `"KILN-E1102"` | `"KILN-E1102"` | A container image is invalid, or Kiln does not support it. |
| <a id="property-containerimageplatform"></a> `ContainerImagePlatform` | `"KILN-E1106"` | `"KILN-E1106"` | A container image does not support the architecture of the host. |
| <a id="property-cpuprofilenotmet"></a> `CpuProfileNotMet` | `"KILN-E0417"` | `"KILN-E0417"` | The host lacks a CPU feature of the CPU profile. |
| <a id="property-deadlinepassed"></a> `DeadlinePassed` | `"KILN-E0316"` | `"KILN-E0316"` | The deadline of a VM has passed. |
| <a id="property-debuggerattached"></a> `DebuggerAttached` | `"KILN-E0315"` | `"KILN-E0315"` | A debugger is attached to the VM. |
| <a id="property-descriptornotpassed"></a> `DescriptorNotPassed` | `"KILN-E0416"` | `"KILN-E0416"` | The spec names a file descriptor that was not passed. |
| <a id="property-deviceexists"></a> `DeviceExists` | `"KILN-E0314"` | `"KILN-E0314"` | The VM has another device with this ID. |
| <a id="property-devicenotforkable"></a> `DeviceNotForkable` | `"KILN-E0512"` | `"KILN-E0512"` | The VM has a device that its clones cannot share. |
| <a id="property-devicenotfound"></a> `DeviceNotFound` | `"KILN-E0313"` | `"KILN-E0313"` | The VM has no device with this ID. |
| <a id="property-devicenotreleased"></a> `DeviceNotReleased` | `"KILN-E0908"` | `"KILN-E0908"` | The guest has not released a device in time. |
| <a id="property-devicestuck"></a> `DeviceStuck` | `"KILN-E0903"` | `"KILN-E0903"` | A device does not complete an operation. |
| <a id="property-diskempty"></a> `DiskEmpty` | `"KILN-E0412"` | `"KILN-E0412"` | A disk has no content. |
| <a id="property-diskinuse"></a> `DiskInUse` | `"KILN-E0403"` | `"KILN-E0403"` | Another process uses a disk. |
| <a id="property-disknotopened"></a> `DiskNotOpened` | `"KILN-E0401"` | `"KILN-E0401"` | The file of a disk cannot be opened. |
| <a id="property-disknotsaveable"></a> `DiskNotSaveable` | `"KILN-E0513"` | `"KILN-E0513"` | A disk cannot be included in a snapshot, or must be included. |
| <a id="property-disknotserved"></a> `DiskNotServed` | `"KILN-E0423"` | `"KILN-E0423"` | The disk server does not provide the image of a disk. |
| <a id="property-disksizenotpossible"></a> `DiskSizeNotPossible` | `"KILN-E0414"` | `"KILN-E0414"` | A disk of a running VM cannot be changed to the requested size. |
| <a id="property-filesnotcopied"></a> `FilesNotCopied` | `"KILN-E0906"` | `"KILN-E0906"` | Files could not be read or written on the host. |
| <a id="property-guestdatatoolarge"></a> `GuestDataTooLarge` | `"KILN-E0910"` | `"KILN-E0910"` | The guest sent more data than permitted. |
| <a id="property-guestmemorytoosmall"></a> `GuestMemoryTooSmall` | `"KILN-E0202"` | `"KILN-E0202"` | The kernel or the initramfs does not fit in guest memory. |
| <a id="property-guestpanicked"></a> `GuestPanicked` | `"KILN-E0907"` | `"KILN-E0907"` | The guest kernel panicked. |
| <a id="property-guestshutdown"></a> `GuestShutDown` | `"KILN-E0902"` | `"KILN-E0902"` | A vCPU shut down after an unhandled fault (triple fault). |
| <a id="property-gueststuck"></a> `GuestStuck` | `"KILN-E0901"` | `"KILN-E0901"` | A vCPU cannot continue. |
| <a id="property-hiddenbybackend"></a> `HiddenByBackEnd` | `"KILN-E0516"` | `"KILN-E0516"` | An operation needs state or memory writes that only a vhost-user back end or a PCI device of the host knows. |
| <a id="property-hostdevicenotfound"></a> `HostDeviceNotFound` | `"KILN-E0426"` | `"KILN-E0426"` | The host has no PCI device at an address. |
| <a id="property-hostdevicenotready"></a> `HostDeviceNotReady` | `"KILN-E0427"` | `"KILN-E0427"` | The host still uses a PCI device, or has no IOMMU for it. |
| <a id="property-hostdevicenotusable"></a> `HostDeviceNotUsable` | `"KILN-E0428"` | `"KILN-E0428"` | A PCI device of the host cannot be passed through. |
| <a id="property-hostexhausted"></a> `HostExhausted` | `"KILN-E0104"` | `"KILN-E0104"` | The host has reached a limit for memory, threads or open files. |
| <a id="property-hostnotreached"></a> `HostNotReached` | `"KILN-E1003"` | `"KILN-E1003"` | The host of a remote VM cannot be reached, or the TLS handshake failed. |
| <a id="property-hostpagesize"></a> `HostPageSize` | `"KILN-E0109"` | `"KILN-E0109"` | The kernel of the host has pages of another size than 4 KiB. |
| <a id="property-imagelost"></a> `ImageLost` | `"KILN-E0517"` | `"KILN-E0517"` | The image of a pmem device can no longer be read. |
| <a id="property-imagenotusable"></a> `ImageNotUsable` | `"KILN-E0425"` | `"KILN-E0425"` | The image of a disk is invalid in its format, or needs an unsupported feature. |
| <a id="property-imagesizenotsupported"></a> `ImageSizeNotSupported` | `"KILN-E0422"` | `"KILN-E0422"` | The size of a writable image of a pmem device is not a multiple of 2 MiB. |
| <a id="property-imagestorenotusable"></a> `ImageStoreNotUsable` | `"KILN-E1103"` | `"KILN-E1103"` | The store for container images cannot be read or written. |
| <a id="property-internal"></a> `Internal` | `"KILN-E9901"` | `"KILN-E9901"` | A bug in Kiln. |
| <a id="property-invalidkernelarguments"></a> `InvalidKernelArguments` | `"KILN-E0203"` | `"KILN-E0203"` | The kernel arguments are too long, or contain a null byte. |
| <a id="property-invalidspecsyntax"></a> `InvalidSpecSyntax` | `"KILN-E0204"` | `"KILN-E0204"` | The spec is not valid TOML or JSON. |
| <a id="property-invalidvalue"></a> `InvalidValue` | `"KILN-E0205"` | `"KILN-E0205"` | A spec field has an invalid value. |
| <a id="property-jailcontrolgroupnotusable"></a> `JailControlGroupNotUsable` | `"KILN-E0803"` | `"KILN-E0803"` | The control group cannot be created, configured or joined. |
| <a id="property-jailnamespacenotentered"></a> `JailNamespaceNotEntered` | `"KILN-E0804"` | `"KILN-E0804"` | The process cannot enter a namespace. |
| <a id="property-jailneedsroot"></a> `JailNeedsRoot` | `"KILN-E0801"` | `"KILN-E0801"` | Creating a jail requires root. |
| <a id="property-jailrightsnotdropped"></a> `JailRightsNotDropped` | `"KILN-E0805"` | `"KILN-E0805"` | The process cannot drop its privileges. |
| <a id="property-jailrootnotusable"></a> `JailRootNotUsable` | `"KILN-E0802"` | `"KILN-E0802"` | The directory cannot be used as a jail root. |
| <a id="property-kernelnotread"></a> `KernelNotRead` | `"KILN-E0408"` | `"KILN-E0408"` | The kernel or the initramfs cannot be read. |
| <a id="property-kernelnotsupported"></a> `KernelNotSupported` | `"KILN-E0409"` | `"KILN-E0409"` | The format of the kernel is not supported. |
| <a id="property-kvmnotallowed"></a> `KvmNotAllowed` | `"KILN-E0101"` | `"KILN-E0101"` | The user may not open `/dev/kvm`. |
| <a id="property-kvmtooold"></a> `KvmTooOld` | `"KILN-E0103"` | `"KILN-E0103"` | KVM lacks a capability. |
| <a id="property-lockedmemorylimit"></a> `LockedMemoryLimit` | `"KILN-E0429"` | `"KILN-E0429"` | The process may not lock the guest memory for PCI devices. |
| <a id="property-malformedrequest"></a> `MalformedRequest` | `"KILN-E0701"` | `"KILN-E0701"` | The request is not valid HTTP, or its content is malformed. |
| <a id="property-memorynotserved"></a> `MemoryNotServed` | `"KILN-E0508"` | `"KILN-E0508"` | The memory server of a VM did not provide its memory. |
| <a id="property-methodnotallowed"></a> `MethodNotAllowed` | `"KILN-E0703"` | `"KILN-E0703"` | The path does not support the method. |
| <a id="property-migrationinterrupted"></a> `MigrationInterrupted` | `"KILN-E0518"` | `"KILN-E0518"` | The connection between the hosts of a migration ended early. |
| <a id="property-migrationnotsupported"></a> `MigrationNotSupported` | `"KILN-E0519"` | `"KILN-E0519"` | The other side of a migration does not support this kind of migration. |
| <a id="property-migrationoutcomeunknown"></a> `MigrationOutcomeUnknown` | `"KILN-E0522"` | `"KILN-E0522"` | The connection ended during the handover of a VM, so the VM may run on the destination. |
| <a id="property-migrationpausetoolong"></a> `MigrationPauseTooLong` | `"KILN-E0521"` | `"KILN-E0521"` | The guest writes too much memory for a migration with a short pause. |
| <a id="property-migrationrefused"></a> `MigrationRefused` | `"KILN-E0520"` | `"KILN-E0520"` | The destination of a migration cannot run the VM. |
| <a id="property-missingfield"></a> `MissingField` | `"KILN-E0206"` | `"KILN-E0206"` | A required spec field is missing. |
| <a id="property-nametaken"></a> `NameTaken` | `"KILN-E0305"` | `"KILN-E0305"` | A VM with this name already exists. |
| <a id="property-nestedvirtualizationnotoffered"></a> `NestedVirtualizationNotOffered` | `"KILN-E0419"` | `"KILN-E0419"` | KVM on the host does not offer nested virtualization. |
| <a id="property-networknotmade"></a> `NetworkNotMade` | `"KILN-E0411"` | `"KILN-E0411"` | A network for the VM cannot be created. |
| <a id="property-noballoon"></a> `NoBalloon` | `"KILN-E0310"` | `"KILN-E0310"` | The VM has no balloon. |
| <a id="property-noconsole"></a> `NoConsole` | `"KILN-E0308"` | `"KILN-E0308"` | The VM has no console. |
| <a id="property-noiouring"></a> `NoIoUring` | `"KILN-E0105"` | `"KILN-E0105"` | The kernel refused to set up `io_uring` for a disk. |
| <a id="property-nokvm"></a> `NoKvm` | `"KILN-E0102"` | `"KILN-E0102"` | `/dev/kvm` does not exist. |
| <a id="property-nosuchpath"></a> `NoSuchPath` | `"KILN-E0702"` | `"KILN-E0702"` | The API has no such path. |
| <a id="property-notadisk"></a> `NotADisk` | `"KILN-E0402"` | `"KILN-E0402"` | The path of a disk is neither a regular file nor a block device. |
| <a id="property-notap"></a> `NoTap` | `"KILN-E0404"` | `"KILN-E0404"` | The tap device does not exist. |
| <a id="property-notforkable"></a> `NotForkable` | `"KILN-E0511"` | `"KILN-E0511"` | The VM was not created as forkable. |
| <a id="property-nothotpluggable"></a> `NotHotpluggable` | `"KILN-E0312"` | `"KILN-E0312"` | The VM was not created for hotplug. |
| <a id="property-notpossibleremotely"></a> `NotPossibleRemotely` | `"KILN-E1004"` | `"KILN-E1004"` | The operation works only on the host of the VM. |
| <a id="property-novsock"></a> `NoVsock` | `"KILN-E0311"` | `"KILN-E0311"` | The VM has no vsock device. |
| <a id="property-overlaynotusable"></a> `OverlayNotUsable` | `"KILN-E0413"` | `"KILN-E0413"` | The overlay of a disk is invalid, or belongs to another disk. |
| <a id="property-panicdumpnotopened"></a> `PanicDumpNotOpened` | `"KILN-E0424"` | `"KILN-E0424"` | The file for the crash dump after a panic cannot be used. |
| <a id="property-panicsnapshotnotopened"></a> `PanicSnapshotNotOpened` | `"KILN-E0431"` | `"KILN-E0431"` | The directory for the snapshot after a panic cannot be used. |
| <a id="property-processgone"></a> `ProcessGone` | `"KILN-E0306"` | `"KILN-E0306"` | The process of a VM ended without removing the VM. |
| <a id="property-processnotanswering"></a> `ProcessNotAnswering` | `"KILN-E0307"` | `"KILN-E0307"` | The process of a VM does not respond, or sends an invalid response. |
| <a id="property-processnotstarted"></a> `ProcessNotStarted` | `"KILN-E0108"` | `"KILN-E0108"` | The process of a background VM did not start. |
| <a id="property-programnotstarted"></a> `ProgramNotStarted` | `"KILN-E0911"` | `"KILN-E0911"` | The program of a container image could not start, or its guest failed. |
| <a id="property-registryaccessdenied"></a> `RegistryAccessDenied` | `"KILN-E1108"` | `"KILN-E1108"` | A registry denies access to a container image. |
| <a id="property-registrycontentwrong"></a> `RegistryContentWrong` | `"KILN-E1107"` | `"KILN-E1107"` | A registry has sent content with a wrong digest. |
| <a id="property-registrynotreachable"></a> `RegistryNotReachable` | `"KILN-E1110"` | `"KILN-E1110"` | A registry cannot be reached. |
| <a id="property-registryratelimit"></a> `RegistryRateLimit` | `"KILN-E1109"` | `"KILN-E1109"` | A registry accepts no more requests from the user for now. |
| <a id="property-registryresponse"></a> `RegistryResponse` | `"KILN-E1111"` | `"KILN-E1111"` | A registry has failed, or does not follow the protocol. |
| <a id="property-requesttoolarge"></a> `RequestTooLarge` | `"KILN-E0704"` | `"KILN-E0704"` | The request is too large. |
| <a id="property-runtimedirectorynotusable"></a> `RuntimeDirectoryNotUsable` | `"KILN-E0107"` | `"KILN-E0107"` | The runtime directory of the user cannot be used. |
| <a id="property-sharenotserved"></a> `ShareNotServed` | `"KILN-E0418"` | `"KILN-E0418"` | A host directory cannot be shared with the guest. |
| <a id="property-snapshotdamaged"></a> `SnapshotDamaged` | `"KILN-E0506"` | `"KILN-E0506"` | A snapshot is incomplete, or was modified. |
| <a id="property-snapshotformatnotsupported"></a> `SnapshotFormatNotSupported` | `"KILN-E0507"` | `"KILN-E0507"` | This version of Kiln does not support the snapshot format. |
| <a id="property-snapshotinprogress"></a> `SnapshotInProgress` | `"KILN-E0502"` | `"KILN-E0502"` | A snapshot of the VM is being written. |
| <a id="property-snapshotinterrupted"></a> `SnapshotInterrupted` | `"KILN-E0504"` | `"KILN-E0504"` | The VM ended while its snapshot was written. |
| <a id="property-snapshotnotread"></a> `SnapshotNotRead` | `"KILN-E0505"` | `"KILN-E0505"` | A snapshot file cannot be read, or is not a snapshot file. |
| <a id="property-snapshotnotwritten"></a> `SnapshotNotWritten` | `"KILN-E0503"` | `"KILN-E0503"` | A snapshot cannot be written to its files. |
| <a id="property-snapshotparentmissing"></a> `SnapshotParentMissing` | `"KILN-E0510"` | `"KILN-E0510"` | The parent of a snapshot is missing. |
| <a id="property-specnotread"></a> `SpecNotRead` | `"KILN-E0207"` | `"KILN-E0207"` | The spec file cannot be read. |
| <a id="property-statenotallowed"></a> `StateNotAllowed` | `"KILN-E0301"` | `"KILN-E0301"` | The operation is not possible in the current state of the VM. |
| <a id="property-statenotrestorable"></a> `StateNotRestorable` | `"KILN-E0501"` | `"KILN-E0501"` | A saved VM cannot be restored on this host, or at all. |
| <a id="property-streamnotrestorable"></a> `StreamNotRestorable` | `"KILN-E0515"` | `"KILN-E0515"` | A VM cannot be restored directly from this snapshot stream. |
| <a id="property-tapinuse"></a> `TapInUse` | `"KILN-E0405"` | `"KILN-E0405"` | Another process uses a tap device. |
| <a id="property-tapnotallowed"></a> `TapNotAllowed` | `"KILN-E0406"` | `"KILN-E0406"` | The process lacks the permission to use a tap device. |
| <a id="property-unknownfield"></a> `UnknownField` | `"KILN-E0201"` | `"KILN-E0201"` | The spec has an unknown field. |
| <a id="property-upgraderequired"></a> `UpgradeRequired` | `"KILN-E0705"` | `"KILN-E0705"` | The path requires an HTTP upgrade. |
| <a id="property-usernetworknotmade"></a> `UserNetworkNotMade` | `"KILN-E0415"` | `"KILN-E0415"` | A userspace network for the VM cannot be created. |
| <a id="property-vhostnotoffered"></a> `VhostNotOffered` | `"KILN-E0420"` | `"KILN-E0420"` | The host does not offer vhost-net to the VM. |
| <a id="property-vmexists"></a> `VmExists` | `"KILN-E0303"` | `"KILN-E0303"` | The process already has another VM. |
| <a id="property-vmnotfound"></a> `VmNotFound` | `"KILN-E0302"` | `"KILN-E0302"` | No VM has this name. |
| <a id="property-vsocksocketnotmade"></a> `VsockSocketNotMade` | `"KILN-E0407"` | `"KILN-E0407"` | The vsock socket cannot be created. |
| <a id="property-workingsetunknown"></a> `WorkingSetUnknown` | `"KILN-E0514"` | `"KILN-E0514"` | The working set of a restored VM is unknown. |

## Functions

### connectToGuest()

> **connectToGuest**(`vsock`, `port`, `options?`): `Promise`\<`Socket`\>

Connects to a vsock port of a guest through the socket in `VsockSpec.socket`.

This retries until a program in the guest listens on the port. After an abort, it rejects with a
[PortClosedError](#portclosederror) if the guest is running, and with the reason of the signal if the guest does
not respond. The signal does not apply to the established connection. For a VM on another host, use
`Client.connectToGuest`.

As usual in Node.js, the connection ends when the guest ends its output. To write after that, set
`allowHalfOpen` of the connection to `true`, and call `end` later.

#### Parameters

| Parameter | Type |
| ------ | ------ |
| `vsock` | `string` |
| `port` | `number` |
| `options?` | [`RequestOptions`](#requestoptions) |

#### Returns

`Promise`\<`Socket`\>

***

### launch()

> **launch**(`socket`, `options?`): `Promise`\<[`Process`](#process)\>

Starts a Kiln process with an API socket, and waits until it accepts connections.

If another process listens on the socket, this waits for up to 500 ms, because a killed process can
release its socket late. Then it throws a [LaunchError](#launcherror).

The program must have the version of this package or a later one.

```ts
await using vmm = await launch("/run/web.sock");
```

#### Parameters

| Parameter | Type |
| ------ | ------ |
| `socket` | `string` |
| `options?` | [`LaunchOptions`](#launchoptions) |

#### Returns

`Promise`\<[`Process`](#process)\>

***

### launchInJail()

> **launchInJail**(`jail`, `options?`): `Promise`\<[`Process`](#process)\>

Starts a Kiln process in a jail, and waits until its API is available.

This requires root privileges, which the process drops before it serves the API.

#### Parameters

| Parameter | Type |
| ------ | ------ |
| `jail` | [`Jail`](#jail) |
| `options?` | [`LaunchOptions`](#launchoptions) |

#### Returns

`Promise`\<[`Process`](#process)\>

***

### parseSize()

> **parseSize**(`text`): `number`

Returns the number of bytes in a size such as `512MiB`.

#### Parameters

| Parameter | Type |
| ------ | ------ |
| `text` | `string` |

#### Returns

`number`

***

### pathInJail()

> **pathInJail**(`jail`, `path`): `string`

Converts a path in the jail to a path on the host.

Do not follow links in the jail after the VM has run. A guest that escaped from its VM can have
created links to locations outside the jail.

#### Parameters

| Parameter | Type |
| ------ | ------ |
| `jail` | [`Jail`](#jail) |
| `path` | `string` |

#### Returns

`string`
