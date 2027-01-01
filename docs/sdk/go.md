<!-- Written by sdk/go/internal/reference. Do not edit. -->

# Go SDK reference

All public types and functions of the [Go SDK](../../sdk/go/README.md). The [guide](README.md) shows
the main tasks. On a computer with Go, `go doc` prints the same text.

- [Package kiln](#package-kiln)
- [Package memoryserver](#package-memoryserver)
- [Package diskserver](#package-diskserver)

## Package kiln

```go
import "github.com/konradasb/kiln/sdk/go"
```

Package kiln runs virtual machines with Kiln.

Each VM has its own kiln process, which serves an API on a Unix socket. [Launch](#kiln.Launch) starts such a process, and [NewClient](#kiln.NewClient) connects to an existing one:

```go
vmm, err := kiln.Launch(ctx, exec.Command("kiln"), "/run/web.sock")
if err != nil {
	return err
}
vm, err := vmm.Run(ctx, kiln.Spec{
	Name:   "web",
	Boot:   kiln.Boot{Kernel: "/images/vmlinux"},
	Memory: kiln.Memory{Size: 512 * kiln.MiB},
	Disks:  []kiln.Disk{{Path: "/images/web.ext4"}},
	Vsock:  &kiln.Vsock{Socket: "/run/web.vsock"},
})
```

If the guest runs kiln-agent, this program can run commands in it, similar to [os/exec.Cmd](https://pkg.go.dev/os/exec#Cmd):

```go
agent := kiln.NewAgent("/run/web.vsock")
output, err := agent.Command("uname", "-r").Output(ctx)
```

[Agent.CopyIn](#kiln.Agent.CopyIn) and [Agent.CopyOut](#kiln.Agent.CopyOut) copy files, and [Agent.Dial](#kiln.Agent.Dial) connects to a TCP server in the guest, which needs no network card.

[Client.Snapshot](#kiln.Client.Snapshot) saves a VM, and [Client.Restore](#kiln.Client.Restore) restores it in another process. [Client.Fork](#kiln.Client.Fork) creates clones of a running VM, and [Client.Migrate](#kiln.Client.Migrate) moves it to another host.

[NewRemoteClient](#kiln.NewRemoteClient) connects to a VM on another host, which "kiln expose" serves over TLS:

```go
client, err := kiln.NewRemoteClient("10.0.0.2:7443", kiln.Credentials{
	Certificate:   "client.pem",
	Key:           "client.key",
	HostAuthority: "clients.pem",
})
```

[NewRemoteClientWithToken](#kiln.NewRemoteClientWithToken) connects to VMs behind a gateway that identifies its clients by access tokens.

### Errors

Each error of Kiln has a stable code, with a constant in this package:

```go
if errors.Is(err, kiln.ErrVMNotFound) {
	...
}
```

[errors.As](https://pkg.go.dev/errors#As) with an [\*Error](#kiln.Error) returns the details: the failed operation, the cause and the fix.

### Contexts

A request ends with its context, and then returns the cause. A cancelled snapshot is discarded, and a cancelled [Client.Fork](#kiln.Client.Fork) kills existing children. Any other operation may have taken effect or not, as after [ErrInterrupted](#kiln.ErrInterrupted). [Client.VM](#kiln.Client.VM) returns the actual state.

### Index of package kiln

- [`DialGuest`](#kiln.DialGuest)
- [`Agent`](#kiln.Agent): [`NewAgent`](#kiln.NewAgent), [`.Command`](#kiln.Agent.Command), [`.CopyIn`](#kiln.Agent.CopyIn), [`.CopyOut`](#kiln.Agent.CopyOut), [`.Dial`](#kiln.Agent.Dial), [`.Ready`](#kiln.Agent.Ready), [`.WriteFile`](#kiln.Agent.WriteFile)
- [`AgentError`](#kiln.AgentError): [`.Error`](#kiln.AgentError.Error), [`.Is`](#kiln.AgentError.Is)
- [`AgentOption`](#kiln.AgentOption): [`WithMaxCopySize`](#kiln.WithMaxCopySize), [`WithPatience`](#kiln.WithPatience)
- [`Balloon`](#kiln.Balloon)
- [`BalloonOverrides`](#kiln.BalloonOverrides)
- [`BalloonStatus`](#kiln.BalloonStatus)
- [`Boot`](#kiln.Boot)
- [`BootOverrides`](#kiln.BootOverrides)
- [`ByteSize`](#kiln.ByteSize): [`.MarshalText`](#kiln.ByteSize.MarshalText), [`.String`](#kiln.ByteSize.String), [`.UnmarshalText`](#kiln.ByteSize.UnmarshalText)
- [`CPU`](#kiln.CPU)
- [`CPUArchitecture`](#kiln.CPUArchitecture)
- [`CPULevel`](#kiln.CPULevel)
- [`CPUProfile`](#kiln.CPUProfile)
- [`CPUSignature`](#kiln.CPUSignature)
- [`CPUUpdate`](#kiln.CPUUpdate)
- [`CPUVendor`](#kiln.CPUVendor)
- [`Child`](#kiln.Child)
- [`ChildNetwork`](#kiln.ChildNetwork): [`CreateNetworks`](#kiln.CreateNetworks), [`.Close`](#kiln.ChildNetwork.Close)
- [`Client`](#kiln.Client): [`NewClient`](#kiln.NewClient), [`NewRemoteClient`](#kiln.NewRemoteClient), [`NewRemoteClientWithToken`](#kiln.NewRemoteClientWithToken), [`.AddDisk`](#kiln.Client.AddDisk), [`.AddHostDevice`](#kiln.Client.AddHostDevice), [`.AddNetwork`](#kiln.Client.AddNetwork), [`.AddPmem`](#kiln.Client.AddPmem), [`.AddShare`](#kiln.Client.AddShare), [`.AddVhostUser`](#kiln.Client.AddVhostUser), [`.Agent`](#kiln.Client.Agent), [`.AllowOnly`](#kiln.Client.AllowOnly), [`.Balloon`](#kiln.Client.Balloon), [`.Console`](#kiln.Client.Console), [`.Create`](#kiln.Client.Create), [`.CreateDump`](#kiln.Client.CreateDump), [`.Debugger`](#kiln.Client.Debugger), [`.Delete`](#kiln.Client.Delete), [`.DialGuest`](#kiln.Client.DialGuest), [`.Events`](#kiln.Client.Events), [`.Fork`](#kiln.Client.Fork), [`.MergeUnlistedLayers`](#kiln.Client.MergeUnlistedLayers), [`.Metrics`](#kiln.Client.Metrics), [`.Migrate`](#kiln.Client.Migrate), [`.Pause`](#kiln.Client.Pause), [`.ReclaimMemory`](#kiln.Client.ReclaimMemory), [`.RecordWorkingSet`](#kiln.Client.RecordWorkingSet), [`.RemoveDisk`](#kiln.Client.RemoveDisk), [`.RemoveHostDevice`](#kiln.Client.RemoveHostDevice), [`.RemoveNetwork`](#kiln.Client.RemoveNetwork), [`.RemovePmem`](#kiln.Client.RemovePmem), [`.RemoveShare`](#kiln.Client.RemoveShare), [`.RemoveVhostUser`](#kiln.Client.RemoveVhostUser), [`.ResizeDisk`](#kiln.Client.ResizeDisk), [`.ResizeMemory`](#kiln.Client.ResizeMemory), [`.ResizeVCPUs`](#kiln.Client.ResizeVCPUs), [`.Restore`](#kiln.Client.Restore), [`.Resume`](#kiln.Client.Resume), [`.Run`](#kiln.Client.Run), [`.Shutdown`](#kiln.Client.Shutdown), [`.Snapshot`](#kiln.Client.Snapshot), [`.Socket`](#kiln.Client.Socket), [`.Start`](#kiln.Client.Start), [`.Stop`](#kiln.Client.Stop), [`.StreamSnapshot`](#kiln.Client.StreamSnapshot), [`.Update`](#kiln.Client.Update), [`.UseMergedLayer`](#kiln.Client.UseMergedLayer), [`.VM`](#kiln.Client.VM), [`.VMs`](#kiln.Client.VMs), [`.Version`](#kiln.Client.Version), [`.Wait`](#kiln.Client.Wait), [`.WithTraceContext`](#kiln.Client.WithTraceContext)
- [`Cmd`](#kiln.Cmd): [`.CombinedOutput`](#kiln.Cmd.CombinedOutput), [`.Output`](#kiln.Cmd.Output), [`.Resize`](#kiln.Cmd.Resize), [`.Run`](#kiln.Cmd.Run), [`.Signal`](#kiln.Cmd.Signal), [`.Start`](#kiln.Cmd.Start), [`.Wait`](#kiln.Cmd.Wait)
- [`CreateOption`](#kiln.CreateOption)
- [`Credentials`](#kiln.Credentials)
- [`Deadline`](#kiln.Deadline)
- [`DeadlineAction`](#kiln.DeadlineAction)
- [`Disk`](#kiln.Disk)
- [`DiskFormat`](#kiln.DiskFormat)
- [`DiskOverrides`](#kiln.DiskOverrides)
- [`DiskServer`](#kiln.DiskServer)
- [`DiskUpdate`](#kiln.DiskUpdate)
- [`Dump`](#kiln.Dump)
- [`Error`](#kiln.Error): [`.Error`](#kiln.Error.Error), [`.Is`](#kiln.Error.Is)
- [`ErrorCode`](#kiln.ErrorCode): [`.Error`](#kiln.ErrorCode.Error)
- [`Event`](#kiln.Event)
- [`EventType`](#kiln.EventType)
- [`ExitError`](#kiln.ExitError): [`.Error`](#kiln.ExitError.Error), [`.ExitCode`](#kiln.ExitError.ExitCode)
- [`Feature`](#kiln.Feature)
- [`ForkOption`](#kiln.ForkOption): [`WithNewOverlays`](#kiln.WithNewOverlays)
- [`ForkedChild`](#kiln.ForkedChild)
- [`Forks`](#kiln.Forks)
- [`GuestConn`](#kiln.GuestConn): [`.Close`](#kiln.GuestConn.Close), [`.CloseWrite`](#kiln.GuestConn.CloseWrite), [`.LocalAddr`](#kiln.GuestConn.LocalAddr), [`.Read`](#kiln.GuestConn.Read), [`.RemoteAddr`](#kiln.GuestConn.RemoteAddr), [`.SetDeadline`](#kiln.GuestConn.SetDeadline), [`.SetReadDeadline`](#kiln.GuestConn.SetReadDeadline), [`.SetWriteDeadline`](#kiln.GuestConn.SetWriteDeadline), [`.Write`](#kiln.GuestConn.Write)
- [`GuestMemoryUse`](#kiln.GuestMemoryUse)
- [`HostDevice`](#kiln.HostDevice)
- [`HostProcess`](#kiln.HostProcess)
- [`HugePages`](#kiln.HugePages)
- [`IO`](#kiln.IO)
- [`Jail`](#kiln.Jail): [`.Path`](#kiln.Jail.Path)
- [`LayerCounts`](#kiln.LayerCounts)
- [`LayerServer`](#kiln.LayerServer)
- [`Lifecycle`](#kiln.Lifecycle)
- [`LifecycleOverrides`](#kiln.LifecycleOverrides)
- [`LifecycleUpdate`](#kiln.LifecycleUpdate)
- [`Memory`](#kiln.Memory): [`.Step`](#kiln.Memory.Step)
- [`MemoryOverrides`](#kiln.MemoryOverrides)
- [`MemoryRange`](#kiln.MemoryRange): [`SnapshotMemory`](#kiln.SnapshotMemory)
- [`MemoryState`](#kiln.MemoryState)
- [`MemoryUpdate`](#kiln.MemoryUpdate)
- [`MigrationOption`](#kiln.MigrationOption): [`WithCopiedOverlays`](#kiln.WithCopiedOverlays), [`WithMaxPause`](#kiln.WithMaxPause)
- [`Network`](#kiln.Network)
- [`NetworkBackend`](#kiln.NetworkBackend)
- [`NetworkOption`](#kiln.NetworkOption): [`WithNetwork`](#kiln.WithNetwork)
- [`NetworkOverrides`](#kiln.NetworkOverrides)
- [`NetworkUpdate`](#kiln.NetworkUpdate)
- [`NewOverlay`](#kiln.NewOverlay)
- [`OnDiskTimeout`](#kiln.OnDiskTimeout)
- [`OnPanic`](#kiln.OnPanic)
- [`OnReboot`](#kiln.OnReboot)
- [`OnStop`](#kiln.OnStop)
- [`Overrides`](#kiln.Overrides)
- [`OverridesOption`](#kiln.OverridesOption): [`WithOverrides`](#kiln.WithOverrides)
- [`PausedOption`](#kiln.PausedOption): [`Paused`](#kiln.Paused)
- [`Pmem`](#kiln.Pmem)
- [`PmemOverrides`](#kiln.PmemOverrides)
- [`PmemUpdate`](#kiln.PmemUpdate)
- [`Process`](#kiln.Process): [`Launch`](#kiln.Launch), [`LaunchInJail`](#kiln.LaunchInJail), [`.Exited`](#kiln.Process.Exited), [`.Kill`](#kiln.Process.Kill), [`.PID`](#kiln.Process.PID)
- [`RateLimit`](#kiln.RateLimit)
- [`RestoreOption`](#kiln.RestoreOption): [`WithClockContinued`](#kiln.WithClockContinued), [`WithDiskServer`](#kiln.WithDiskServer), [`WithMemoryLoaded`](#kiln.WithMemoryLoaded), [`WithMemoryServer`](#kiln.WithMemoryServer), [`WithParents`](#kiln.WithParents), [`WithSnapshotFiles`](#kiln.WithSnapshotFiles)
- [`Serial`](#kiln.Serial)
- [`SerialOutput`](#kiln.SerialOutput)
- [`SerialUpdate`](#kiln.SerialUpdate)
- [`Share`](#kiln.Share)
- [`ShareOverrides`](#kiln.ShareOverrides)
- [`Snapshot`](#kiln.Snapshot)
- [`SnapshotFormats`](#kiln.SnapshotFormats)
- [`SnapshotOption`](#kiln.SnapshotOption): [`ChangesSince`](#kiln.ChangesSince), [`WithDisks`](#kiln.WithDisks)
- [`Spec`](#kiln.Spec)
- [`State`](#kiln.State)
- [`Stop`](#kiln.Stop)
- [`StopReason`](#kiln.StopReason)
- [`TerminalSize`](#kiln.TerminalSize)
- [`TokenCredentials`](#kiln.TokenCredentials): [`.Format`](#kiln.TokenCredentials.Format)
- [`Update`](#kiln.Update)
- [`VM`](#kiln.VM)
- [`VMCPU`](#kiln.VMCPU)
- [`VMDeadline`](#kiln.VMDeadline)
- [`VMDisk`](#kiln.VMDisk)
- [`VMMemory`](#kiln.VMMemory)
- [`Version`](#kiln.Version): [`.Has`](#kiln.Version.Has)
- [`VhostUser`](#kiln.VhostUser)
- [`VhostUserOverrides`](#kiln.VhostUserOverrides)
- [`VhostUserType`](#kiln.VhostUserType)
- [`Vsock`](#kiln.Vsock)
- [`VsockOverrides`](#kiln.VsockOverrides)
- [`WorkingSet`](#kiln.WorkingSet)

<a name="kiln.ErrNotConnected"></a><a name="kiln.ErrInterrupted"></a><a name="kiln.ErrInvalidResponse"></a>

The errors for a missing or invalid response. Match them with [errors.Is](https://pkg.go.dev/errors#Is).

```go
var (
    // ErrNotConnected means that no process listens at the socket or the address,
    // because the VM does not exist yet or any more. For a remote VM, the error
    // also matches [ErrHostNotReached], and can have other causes, such as an
    // invalid certificate.
    ErrNotConnected = errors.New("kiln: cannot connect to Kiln")

    // ErrInterrupted means that the connection ended before the response arrived.
    // It is unknown whether the operation took place.
    ErrInterrupted = errors.New("kiln: the connection ended early")

    // ErrInvalidResponse means that the response is invalid: the server is not
    // Kiln, or its version is too new.
    ErrInvalidResponse = errors.New("kiln: invalid response")
)
```

<a name="kiln.ErrAgentProtocol"></a>

ErrAgentProtocol means that the connection to the agent failed, or that the program in the guest is not the agent.

```go
var ErrAgentProtocol = errors.New("kiln: the connection to the guest agent failed")
```

<a name="kiln.ErrPortClosed"></a>

ErrPortClosed means that the guest is running, but no program listens on the port.

```go
var ErrPortClosed = errors.New("kiln: no program in the guest listens on the port")
```

<a name="kiln.ErrSocketInUse"></a>

ErrSocketInUse means that another process already listens on the socket.

```go
var ErrSocketInUse = errors.New("kiln: another process already listens on the socket")
```

<a name="kiln.DialGuest"></a>
### func DialGuest

```go
func DialGuest(ctx context.Context, socket string, port uint32) (*net.UnixConn, error)
```

DialGuest connects to a vsock port of a guest through its [Vsock.Socket](#kiln.Vsock).

DialGuest retries until a program in the guest listens on the port or the context ends. In the latter case, the error matches that of the context, and also [ErrPortClosed](#kiln.ErrPortClosed) if the guest is running. The context does not apply to the established connection. For a VM on another host, use [Client.DialGuest](#kiln.Client.DialGuest).

<a name="kiln.Agent"></a>
### type Agent

Agent is a client of the program kiln-agent in a guest, which runs commands, copies files and connects to servers. The guest must start this program itself.

The guest is not trusted. Its responses can have any content, but they are never written to a path that the caller did not specify.

```go
type Agent struct {
    // contains filtered or unexported fields
}
```

<a name="kiln.NewAgent"></a>
#### func NewAgent

```go
func NewAgent(socket string, options ...AgentOption) *Agent
```

NewAgent returns a client of the agent in the guest with this [Vsock.Socket](#kiln.Vsock). It does not connect yet. For a VM on another host, use [Client.Agent](#kiln.Client.Agent).

<a name="kiln.Agent.Command"></a>
#### func (\*Agent) Command

```go
func (a *Agent) Command(program string, arguments ...string) *Cmd
```

Command returns a command that runs a program in the guest.

<a name="kiln.Agent.CopyIn"></a>
#### func (\*Agent) CopyIn

```go
func (a *Agent) CopyIn(ctx context.Context, from, to string) error
```

CopyIn copies a file or a directory tree into the guest. If to is an existing directory, the copy is created in it, as with cp. Links in a directory are copied as links. After an error, a part of the copy may exist.

<a name="kiln.Agent.CopyOut"></a>
#### func (\*Agent) CopyOut

```go
func (a *Agent) CopyOut(ctx context.Context, from, to string) error
```

CopyOut copies a file or a directory tree from the guest. If to is an existing directory, the copy is created in it, as with cp. After an error, a part of the copy may exist.

The guest determines the amount of data, which is unlimited by default. If it exceeds [WithMaxCopySize](#kiln.WithMaxCopySize), the error matches [ErrGuestDataTooLarge](#kiln.ErrGuestDataTooLarge). Links in a directory are copied as links, whose targets can be any path. CopyOut itself does not follow links out of the copied directory.

<a name="kiln.Agent.Dial"></a>
#### func (\*Agent) Dial

```go
func (a *Agent) Dial(ctx context.Context, port uint16) (*GuestConn, error)
```

Dial connects to a TCP port on the loopback address of the guest. The guest needs no network card, but its loopback interface must be up.

Dial waits until the agent is ready and a program listens on the port, up to the time limit of [WithPatience](#kiln.WithPatience) or the end of the context. If the port is still closed then, the error matches [ErrPortClosed](#kiln.ErrPortClosed). It matches [ErrAgentTooOld](#kiln.ErrAgentTooOld) if the agent does not support connections. The context does not apply to the established connection.

An [net/http.Transport](https://pkg.go.dev/net/http#Transport) can use Dial for its DialContext:

```go
DialContext: func(ctx context.Context, _, _ string) (net.Conn, error) {
	return agent.Dial(ctx, 8080)
},
```

<a name="kiln.Agent.Ready"></a>
#### func (\*Agent) Ready

```go
func (a *Agent) Ready(ctx context.Context) error
```

Ready waits until the agent accepts connections.

<a name="kiln.Agent.WriteFile"></a>
#### func (\*Agent) WriteFile

```go
func (a *Agent) WriteFile(
    ctx context.Context, path string, content []byte, mode fs.FileMode,
) error
```

WriteFile writes a file in the guest with this content and these permissions, like [os.WriteFile](https://pkg.go.dev/os#WriteFile). The umask of the guest agent, usually 0o022, removes some of the permissions. The call replaces an existing file. The directory must exist. After an error, a part of the file may exist. To read a file, run cat.

<a name="kiln.AgentError"></a>
### type AgentError

AgentError is an error of the agent. It matches [fs.ErrNotExist](https://pkg.go.dev/io/fs#ErrNotExist), [fs.ErrPermission](https://pkg.go.dev/io/fs#ErrPermission), [ErrPortClosed](#kiln.ErrPortClosed) and [syscall.ECONNRESET](https://pkg.go.dev/syscall#ECONNRESET) with [errors.Is](https://pkg.go.dev/errors#Is).

```go
type AgentError struct {
    // Reason is "not-found", "not-permitted", "invalid-request", "port-closed",
    // "connection-reset" or "failed". Newer agents may have other reasons.
    Reason string `json:"reason"`

    // Message is the error message of the guest.
    Message string `json:"message"`
}
```

<a name="kiln.AgentError.Error"></a>
#### func (\*AgentError) Error

```go
func (e *AgentError) Error() string
```

Error returns the message.

<a name="kiln.AgentError.Is"></a>
#### func (\*AgentError) Is

```go
func (e *AgentError) Is(target error) bool
```

Is returns whether target corresponds to the reason.

<a name="kiln.AgentOption"></a>
### type AgentOption

AgentOption is an option of [NewAgent](#kiln.NewAgent).

```go
type AgentOption func(*Agent)
```

<a name="kiln.WithMaxCopySize"></a>
#### func WithMaxCopySize

```go
func WithMaxCopySize(size ByteSize) AgentOption
```

WithMaxCopySize sets the maximum size of the data that [Agent.CopyOut](#kiln.Agent.CopyOut) accepts from the guest, which is unlimited by default. The size includes the content of all files, and 4 KiB for each file, directory and link in a copied directory.

<a name="kiln.WithPatience"></a>
#### func WithPatience

```go
func WithPatience(patience time.Duration) AgentOption
```

WithPatience sets the time limit for the agent to start, for example in a guest that is still booting. For [Agent.Dial](#kiln.Agent.Dial), it includes the start of the server. The default is ten seconds. Only the context limits later operations.

<a name="kiln.Balloon"></a>
### type Balloon

Balloon is a virtio-balloon device, which returns guest memory to the host. An empty Balloon enables free page reporting and has a size of zero.

```go
type Balloon struct {
    // Size is the target size of the balloon, a multiple of 4 KiB. [Client.Update]
    // can change it while the VM runs.
    Size ByteSize `json:"size,omitempty"`

    // FreePageReporting enables continuous reports of free memory by the guest,
    // which can reuse this memory at any time. The default is true.
    FreePageReporting *bool `json:"free_page_reporting,omitempty"`

    // DeflateOnOOM allows the guest to take memory from the balloon before it
    // kills a process because of low memory. The default is true.
    DeflateOnOOM *bool `json:"deflate_on_oom,omitempty"`
}
```

<a name="kiln.BalloonOverrides"></a>
### type BalloonOverrides

BalloonOverrides contains the new settings of a balloon.

```go
type BalloonOverrides struct {
    // Size is the target size of the balloon.
    Size *ByteSize `json:"size,omitempty"`
}
```

<a name="kiln.BalloonStatus"></a>
### type BalloonStatus

BalloonStatus is the current state of a balloon.

```go
type BalloonStatus struct {
    // Size is the target size, as in the [Spec].
    Size ByteSize `json:"size"`

    // ActualSize is the size that the guest reports.
    ActualSize ByteSize `json:"actual_size"`

    // Guest contains the memory statistics of the guest. It is nil if the guest is
    // not running or did not respond in time.
    Guest *GuestMemoryUse `json:"guest,omitempty"`
}
```

<a name="kiln.Boot"></a>
### type Boot

Boot contains the boot settings of a VM.

```go
type Boot struct {
    // Kernel is the path of the kernel: an ELF file such as vmlinux, or a bzImage.
    // On aarch64, it is a file in the format Image, which can be compressed. On both,
    // it can also be a unified kernel image.
    Kernel string `json:"kernel,omitempty"`

    // Firmware is the path of UEFI firmware to start instead of a kernel: CLOUDHV.fd
    // of EDK2, or rust-hypervisor-firmware. It starts the boot loader of the first
    // bootable disk, which selects the kernel and its arguments. It is available only
    // for x86-64.
    Firmware string `json:"firmware,omitempty"`

    // Initramfs is the path of the initial RAM filesystem. It replaces the one in a
    // unified kernel image.
    Initramfs string `json:"initramfs,omitempty"`

    // Arguments is the kernel command line. By default, Kiln generates it from the
    // devices of the VM, and appends the one in a unified kernel image.
    Arguments string `json:"arguments,omitempty"`

    // ExtraArguments are appended to the kernel command line.
    ExtraArguments string `json:"extra_arguments,omitempty"`
}
```

<a name="kiln.BootOverrides"></a>
### type BootOverrides

BootOverrides contains the files for the next boot of a VM.

```go
type BootOverrides struct {
    // Kernel is the path of the kernel.
    Kernel string `json:"kernel,omitempty"`

    // Firmware is the path of the UEFI firmware.
    Firmware string `json:"firmware,omitempty"`

    // Initramfs is the path of the initial RAM filesystem.
    Initramfs string `json:"initramfs,omitempty"`
}
```

<a name="kiln.ByteSize"></a>
### type ByteSize

ByteSize is a size in bytes. The API represents it as a string with a unit, such as "512MiB".

```go
type ByteSize uint64
```

<a name="kiln.KiB"></a><a name="kiln.MiB"></a><a name="kiln.GiB"></a><a name="kiln.TiB"></a>

The units of a ByteSize.

```go
const (
    KiB ByteSize = 1 << (10 * (iota + 1))
    MiB
    GiB
    TiB
)
```

<a name="kiln.ByteSize.MarshalText"></a>
#### func (ByteSize) MarshalText

```go
func (s ByteSize) MarshalText() ([]byte, error)
```

MarshalText returns the same text as String.

<a name="kiln.ByteSize.String"></a>
#### func (ByteSize) String

```go
func (s ByteSize) String() string
```

String returns the size in the largest unit that divides it.

<a name="kiln.ByteSize.UnmarshalText"></a>
#### func (\*ByteSize) UnmarshalText

```go
func (s *ByteSize) UnmarshalText(text []byte) error
```

UnmarshalText parses a number with a unit: B, KiB, MiB, GiB or TiB.

<a name="kiln.CPU"></a>
### type CPU

CPU contains the vCPU settings of a VM.

```go
type CPU struct {
    // Count is the number of vCPUs. The default is one. If Max is set,
    // [Client.Update] can change the number for a running VM.
    Count int `json:"count,omitempty"`

    // Max is the maximum number of vCPUs of the running VM. By default, the number
    // cannot change. Each possible vCPU needs a thread and some memory of the host,
    // even if the guest cannot use it.
    Max int `json:"max,omitempty"`

    // PerformanceCounters exposes the performance counters of the CPU to the
    // guest. They can slow down the boot.
    PerformanceCounters bool `json:"performance_counters,omitempty"`

    // NestedVirtualization lets the guest run VMs itself. It exposes more of the
    // host's kernel to the guest. It is available only on x86-64.
    NestedVirtualization bool `json:"nested_virtualization,omitempty"`

    // HyperV gives the guest the Hyper-V interface of KVM, which Windows requires
    // for an efficient clock. It is available only on x86-64.
    HyperV bool `json:"hyper_v,omitempty"`

    // Profile limits the CPU features of the guest, so that it can move between
    // hosts with different CPU models. By default, the guest has all features of
    // the host.
    Profile *CPUProfile `json:"profile,omitempty"`
}
```

<a name="kiln.CPUArchitecture"></a>
### type CPUArchitecture

CPUArchitecture is a processor architecture.

```go
type CPUArchitecture string
```

<a name="kiln.CPUX86_64"></a><a name="kiln.CPUAArch64"></a>

The processor architectures.

```go
const (
    // CPUX86_64 is the 64-bit architecture of Intel and AMD.
    CPUX86_64 CPUArchitecture = "x86-64"
    // CPUAArch64 is the 64-bit architecture of Arm.
    CPUAArch64 CPUArchitecture = "aarch64"
)
```

<a name="kiln.CPULevel"></a>
### type CPULevel

CPULevel is an x86-64 microarchitecture level.

```go
type CPULevel string
```

<a name="kiln.CPULevelV2"></a><a name="kiln.CPULevelV3"></a><a name="kiln.CPULevelV4"></a>

The microarchitecture levels.

```go
const (
    // CPULevelV2 includes SSE4.2 and POPCNT, which CPUs have since about 2009.
    CPULevelV2 CPULevel = "x86-64-v2"
    // CPULevelV3 includes AVX2, BMI and FMA: Intel since Haswell, AMD since Zen.
    CPULevelV3 CPULevel = "x86-64-v3"
    // CPULevelV4 includes AVX-512: Intel servers since Skylake, AMD since Zen 4.
    CPULevelV4 CPULevel = "x86-64-v4"
)
```

<a name="kiln.CPUProfile"></a>
### type CPUProfile

CPUProfile limits the CPU features of a guest, so that it can move between hosts with different CPU models. With Level or Features, the guest has only these features. Without both, the guest has those of the host.

The command \`kiln cpu common\` prints a profile for several hosts.

```go
type CPUProfile struct {
    // Architecture is the architecture of the hosts. The default is CPUX86_64.
    Architecture CPUArchitecture `json:"architecture,omitempty"`

    // Level is an x86-64 microarchitecture level. The guest also has the
    // vulnerability mitigations of the host.
    Level CPULevel `json:"level,omitempty"`

    // Features are additional features, by their Linux names, such as aes. The
    // host must support all of them.
    Features []string `json:"features,omitempty"`

    // Without contains features to hide from the guest, together with all features
    // that depend on them.
    Without []string `json:"without,omitempty"`

    // Vendor is the required CPU vendor of an x86-64 host. The default is any
    // vendor.
    Vendor CPUVendor `json:"vendor,omitempty"`

    // Signature is the CPU model that the guest sees, on x86-64. The default is
    // that of the host.
    Signature *CPUSignature `json:"signature,omitempty"`

    // MIDR is the required CPU model of an aarch64 host: the value of MIDR_EL1 in
    // hexadecimal notation, such as 0x413fd0c1. The default is any model.
    MIDR string `json:"midr,omitempty"`

    // AddressBits is the width of physical addresses. The default is that of the
    // host.
    AddressBits int `json:"address_bits,omitempty"`
}
```

<a name="kiln.CPUSignature"></a>
### type CPUSignature

CPUSignature is a CPU model, with the numbers that lscpu prints.

```go
type CPUSignature struct {
    // Family is the family.
    Family int `json:"family"`

    // Model is the model within the family.
    Model int `json:"model"`

    // Stepping is the revision of the model.
    Stepping int `json:"stepping"`
}
```

<a name="kiln.CPUUpdate"></a>
### type CPUUpdate

CPUUpdate contains the new settings of the vCPUs of a VM.

```go
type CPUUpdate struct {
    // Count is the requested number of vCPUs, from 1 up to [CPU.Max]. The guest can
    // use additional vCPUs at once, and releases vCPUs asynchronously.
    // [VMCPU.Count] is the current number.
    Count *int `json:"count,omitempty"`
}
```

<a name="kiln.CPUVendor"></a>
### type CPUVendor

CPUVendor is a CPU vendor.

```go
type CPUVendor string
```

<a name="kiln.IntelCPU"></a><a name="kiln.AMDCPU"></a>

The CPU vendors.

```go
const (
    // IntelCPU is Intel.
    IntelCPU CPUVendor = "intel"
    // AMDCPU is AMD or Hygon.
    AMDCPU CPUVendor = "amd"
)
```

<a name="kiln.Child"></a>
### type Child

Child describes a VM that [Client.Fork](#kiln.Client.Fork) creates.

```go
type Child struct {
    // Name is the name of the child.
    Name string

    // Socket is the path of the API socket of the child. Fork creates the socket,
    // and removes it if the child is not created. The caller must remove it
    // afterwards.
    Socket string

    // Stdin, Stdout and Stderr are those of the child's process. The default for
    // each is that of the parent. Stdout receives the output of the guest, unless
    // the parent has no console. Stderr receives the error messages of Kiln.
    Stdin, Stdout, Stderr *os.File

    // KeepOutput is the amount of the newest output that Stdout keeps, if it is a
    // file. Zero means no limit.
    KeepOutput ByteSize

    // VsockSocket is the path of the socket for connections from the host to the
    // guest. It is required if the parent has one. Fork creates and removes it
    // like Socket.
    VsockSocket string

    // CID is the vsock context ID of the guest. The default is a random one.
    CID uint32

    // Networks contains the new backend of each network card of the parent, by ID.
    Networks map[string]ChildNetwork

    // Disks contains the new overlays, by disk ID. For each missing disk, Fork
    // creates an overlay of the same kind as that of the parent: a temporary one
    // in the same directory, or a file next to the old one, such as web.overlay.1.
    // This program must be able to read the old one, and checks that the file is an
    // overlay, because the parent's process reports the path. If you do not trust its
    // guest, specify the new overlays yourself.
    Disks map[string]NewOverlay

    // Metadata is the document that the guest can read about itself. The default
    // is that of the parent.
    Metadata map[string]any
}
```

<a name="kiln.ChildNetwork"></a>
### type ChildNetwork

ChildNetwork is the backend of a network card of a child. The guest keeps its addresses, so this must be another network than that of the parent.

```go
type ChildNetwork struct {
    // Tap is a tap device in the network namespace of this program. Fork opens it,
    // unless Device is set.
    Tap string

    // Device is an open tap device with a header of 12 bytes before each frame,
    // for example from another namespace. If the parent has a [NetworkUser]
    // network, Device is a stream socket that is connected to passt with an MTU of
    // 65520. Fork does not close it.
    Device *os.File

    // OtherQueues contains the files of the other queues of Device, if the network
    // card has several [Network.Queues]. Fork does not close them.
    OtherQueues []*os.File

    // Vhost contains open files of /dev/vhost-net, one for each queue of Device, if
    // the network card has [Network.Vhost]. Without them, Kiln serves the card of a
    // child itself. Fork opens these files for the device in Tap, and does not close
    // those of the caller.
    //
    // Such a file keeps the memory of the child allocated, so close it after the
    // fork, and use it for only one VM.
    Vhost []*os.File

    // MTU is the MTU of Device in bytes. It must equal that of the parent.
    MTU int

    // Address is the address of the guest as seen from the host, if there is one,
    // for [VM.Addresses].
    Address netip.Addr

    // Rules is a file that the child keeps open as long as it uses the network,
    // such as the socket that owns the packet filter rules of the host.
    Rules *os.File

    // Ports contains the ports of the host that passt forwards to the guest, for
    // [Network.Ports].
    Ports []string
}
```

<a name="kiln.CreateNetworks"></a>
#### func CreateNetworks

```go
func CreateNetworks(
    ctx context.Context, command *exec.Cmd, card Network, count int,
) ([]ChildNetwork, error)
```

CreateNetworks creates networks for a network card with the backend [NetworkAutomatic](#kiln.NetworkAutomatic) or [NetworkUser](#kiln.NetworkUser), for example one for each child of a fork:

```go
card := vm.Spec.Networks[0]
networks, err := kiln.CreateNetworks(ctx, exec.Command("kiln"), card, 2)
if err != nil {
	return err
}
for index, network := range networks {
	defer network.Close()
	children[index].Networks = map[string]kiln.ChildNetwork{card.ID: network}
}
```

The command contains the program, and CreateNetworks adds the arguments. The program needs the same privileges as for a VM with this network. A network exists until all of its files are closed. A VM has its own copies of them, so close the networks after the fork.

A [NetworkUser](#kiln.NetworkUser) network publishes the [Network.Ports](#kiln.Network) of the card. The parent of a fork still uses its ports, so remove or change them for a child, and create one network at a time.

<a name="kiln.ChildNetwork.Close"></a>
#### func (ChildNetwork) Close

```go
func (n ChildNetwork) Close() error
```

Close closes all files of the network. VMs that use the network keep it.

<a name="kiln.Client"></a>
### type Client

Client sends requests to a Kiln process on this host or on another one. Each request uses its own connection, so a client does not need to be closed. A client is safe for concurrent use.

```go
type Client struct {
    // contains filtered or unexported fields
}
```

<a name="kiln.NewClient"></a>
#### func NewClient

```go
func NewClient(socket string) *Client
```

NewClient returns a client of the Kiln process with this API socket. It does not connect yet. The socket of a VM that "kiln run --detach" has created is $XDG\_RUNTIME\_DIR/kiln/NAME/api.sock or /run/kiln/NAME/api.sock.

If the socket belongs to a user other than root and the current one, its process must have this user. The path may contain a symbolic link only if root or the current user controls the link. Otherwise requests fail with [ErrNotConnected](#kiln.ErrNotConnected).

<a name="kiln.NewRemoteClient"></a>
#### func NewRemoteClient

```go
func NewRemoteClient(address string, credentials Credentials) (*Client, error)
```

NewRemoteClient returns a client of the VM that "kiln expose" serves at an address, such as "10.0.0.2:7443". It reads the credentials, but does not connect yet.

The address can also be a URL with a path, such as "[https://gateway.example/team](https://gateway.example/team)", if a gateway serves several VMs. The client then sends its requests to paths such as "/team/v1/vms". The default port of a URL is 443.

All paths in requests are those of the host of the VM, except for the directory of [Client.Snapshot](#kiln.Client.Snapshot). A TCP connection cannot carry open files. Requests that need them fail with [ErrNotPossibleRemotely](#kiln.ErrNotPossibleRemotely): [Client.Fork](#kiln.Client.Fork), [Client.Migrate](#kiln.Client.Migrate), [Client.RecordWorkingSet](#kiln.Client.RecordWorkingSet), the addition of devices, the merge of disk layers, and paths such as "/dev/fd/5".

If the host refuses the certificate of the client, the first request fails with [ErrInterrupted](#kiln.ErrInterrupted).

<a name="kiln.NewRemoteClientWithToken"></a>
#### func NewRemoteClientWithToken

```go
func NewRemoteClientWithToken(address string, credentials TokenCredentials) (*Client, error)
```

NewRemoteClientWithToken returns a client of VMs behind a gateway that identifies its clients by access tokens. The address has the same forms as for [NewRemoteClient](#kiln.NewRemoteClient), and the same requests are possible.

The client sends the token with each request, only to the host in the address and only over TLS. It never follows a redirection. If the gateway refuses the token, a request fails with [ErrAccessDenied](#kiln.ErrAccessDenied). A client keeps its token, so create another client for a new one.

<a name="kiln.Client.AddDisk"></a>
#### func (\*Client) AddDisk

```go
func (c *Client) AddDisk(ctx context.Context, name string, disk Disk) (*VM, error)
```

AddDisk adds a disk to a running VM, and returns the VM. The guest detects the disk without a rescan. The spec of the VM requires [Lifecycle.Hotplug](#kiln.Lifecycle).

```go
vm, err := client.AddDisk(ctx, "web", kiln.Disk{ID: "data", Path: "/images/data.img"})
```

AddDisk opens the image, and creates the overlay if it does not exist. If the disk has a disk server, AddDisk connects to it, and waits for its answer. A disk without an ID gets the first free one, such as "disk1". If AddDisk fails, the VM is unchanged, unless the error is [ErrInterrupted](#kiln.ErrInterrupted) or that of the context.

<a name="kiln.Client.AddHostDevice"></a>
#### func (\*Client) AddHostDevice

```go
func (c *Client) AddHostDevice(ctx context.Context, name string, device HostDevice) (*VM, error)
```

AddHostDevice adds a PCI device of the host to a running VM, and returns the VM. The guest detects the device without a rescan. The device must be bound to vfio-pci, and the spec of the VM requires [Lifecycle.Hotplug](#kiln.Lifecycle).

The first such device pins the whole memory of the guest, so the call takes longer for a larger VM. A device without an ID gets the first free one, such as "host0".

<a name="kiln.Client.AddNetwork"></a>
#### func (\*Client) AddNetwork

```go
func (c *Client) AddNetwork(
    ctx context.Context, name string, card Network, backend ChildNetwork,
) (*VM, error)
```

AddNetwork adds a network card to a running VM, and returns the VM. The guest detects the card without a rescan, but has to configure its address itself. The spec of the VM requires [Lifecycle.Hotplug](#kiln.Lifecycle).

If backend is the zero value, AddNetwork opens the device in [Network.Tap](#kiln.Network), and /dev/vhost-net if the card has [Network.Vhost](#kiln.Network). Otherwise it uses backend, as for a child of [Client.Fork](#kiln.Client.Fork). [CreateNetworks](#kiln.CreateNetworks) creates a network for a card with another backend. A card without an ID gets the first free one, such as "net1".

<a name="kiln.Client.AddPmem"></a>
#### func (\*Client) AddPmem

```go
func (c *Client) AddPmem(ctx context.Context, name string, device Pmem) (*VM, error)
```

AddPmem adds a pmem device to a running VM, and returns the VM. The guest detects the device without a rescan, and has to mount its file system itself. The spec of the VM requires [Lifecycle.Hotplug](#kiln.Lifecycle). A device without an ID gets the first free one, such as "pmem0".

<a name="kiln.Client.AddShare"></a>
#### func (\*Client) AddShare

```go
func (c *Client) AddShare(ctx context.Context, name string, share Share) (*VM, error)
```

AddShare adds a shared directory to a running VM, and returns the VM. The guest detects the device without a rescan, and has to mount the directory by its tag. The spec of the VM requires [Lifecycle.Hotplug](#kiln.Lifecycle). A share without a tag gets the first free one, such as "share0".

<a name="kiln.Client.AddVhostUser"></a>
#### func (\*Client) AddVhostUser

```go
func (c *Client) AddVhostUser(ctx context.Context, name string, device VhostUser) (*VM, error)
```

AddVhostUser adds a device that another process implements to a running VM, and returns the VM. The guest detects the device without a rescan. The back end must already listen at the socket. The spec of the VM requires [Lifecycle.Hotplug](#kiln.Lifecycle) and [Memory.Shared](#kiln.Memory). A device without an ID gets the first free one, such as "vhost0".

<a name="kiln.Client.Agent"></a>
#### func (\*Client) Agent

```go
func (c *Client) Agent(name string, options ...AgentOption) *Agent
```

Agent returns a client of the agent in the guest of a VM, which can be on another host. It does not connect yet.

<a name="kiln.Client.AllowOnly"></a>
#### func (\*Client) AllowOnly

```go
func (c *Client) AllowOnly(ctx context.Context, name, network string, reach ...string) error
```

AllowOnly restricts the destinations of the network card with this ID to an allowlist, as in [Network](#kiln.Network). Without destinations, everything is blocked. Kiln must have created the network. The allowlist applies to all frames that the guest sends after AllowOnly has returned.

<a name="kiln.Client.Balloon"></a>
#### func (\*Client) Balloon

```go
func (c *Client) Balloon(ctx context.Context, name string) (*BalloonStatus, error)
```

Balloon returns the current state of the balloon of a VM. Requesting the statistics of a running guest takes at most 100 ms.

<a name="kiln.Client.Console"></a>
#### func (\*Client) Console

```go
func (c *Client) Console(ctx context.Context, name string) (io.ReadWriteCloser, error)
```

Console connects to the console of a VM. Reads return the output of the guest from now on, and writes are input for the guest. The connection ends when the VM stops. The context applies only until Console returns.

<a name="kiln.Client.Create"></a>
#### func (\*Client) Create

```go
func (c *Client) Create(
    ctx context.Context, spec Spec, options ...CreateOption,
) (*VM, error)
```

Create creates a VM without starting it. Each Kiln process runs at most one VM. If there is one already, the error is [ErrVMExists](#kiln.ErrVMExists).

A path such as "/dev/fd/5", which is also valid as a tap device, refers to file descriptor 5 of this process. Kiln receives the open file, so it does not need permission to open it. The file must stay open until Create returns. A layer of a disk can also be a file in an open directory, such as "/dev/fd/5/base.layer".

<a name="kiln.Client.CreateDump"></a>
#### func (\*Client) CreateDump

```go
func (c *Client) CreateDump(ctx context.Context, name, path string) (dump *Dump, err error)
```

CreateDump writes a crash dump of a VM to a new file: an ELF core file with the memory of the guest and the registers of its vCPUs. Debuggers such as crash and drgn can read it. The guest continues to run while its memory is copied, except for a short pause.

The file is always on the host of this program. A VM on another host is paused until all data has arrived. If CreateDump fails or the context ends, no file remains. The dump contains all secrets in the memory of the guest, so only this user can read it.

<a name="kiln.Client.Debugger"></a>
#### func (\*Client) Debugger

```go
func (c *Client) Debugger(ctx context.Context, name string) (net.Conn, error)
```

Debugger attaches a debugger to the kernel of a guest. The connection carries the remote protocol of GDB, which [https://github.com/konradasb/kiln/blob/main/docs/debugging.md](https://github.com/konradasb/kiln/blob/main/docs/debugging.md) describes. The VM is paused until the debugger continues it. After the end of the connection, the guest continues, unless the VM was paused before. The context applies only until Debugger returns.

It fails with [ErrDebuggerAttached](#kiln.ErrDebuggerAttached) if the VM already has a debugger.

<a name="kiln.Client.Delete"></a>
#### func (\*Client) Delete

```go
func (c *Client) Delete(ctx context.Context, name string) error
```

Delete kills and removes a VM. Its process then exits.

<a name="kiln.Client.DialGuest"></a>
#### func (\*Client) DialGuest

```go
func (c *Client) DialGuest(ctx context.Context, name string, port uint32) (net.Conn, error)
```

DialGuest connects to a vsock port of a guest, like the function [DialGuest](#kiln.DialGuest). The VM can be on another host, because the connection uses the API instead of the vsock socket.

<a name="kiln.Client.Events"></a>
#### func (\*Client) Events

```go
func (c *Client) Events(ctx context.Context, name string, after uint64) iter.Seq2[Event, error]
```

Events returns the past events of a VM, followed by new ones as they occur. It skips all events up to the number after.

```go
for event, err := range client.Events(ctx, "web", 0) {
	if err != nil {
		return err
	}
	fmt.Println(event.Time, event.Type)
}
```

If the server or a gateway closes the connection, the sequence connects again, and continues after the last event. It ends when the VM is deleted or its process has ended. An error is the last item. It follows five failed attempts to connect within a few seconds, or an error that another attempt cannot fix.

A gateway on another host may close each connection, or refuse it, once the VM has no process. If all five attempts fail and the last one fails in this way, the sequence ends without an error.

A server with too many event streams refuses another one with [ErrHostExhausted](#kiln.ErrHostExhausted). The first request is then repeated up to four times within two seconds. All its other errors are returned at once.

<a name="kiln.Client.Fork"></a>
#### func (\*Client) Fork

```go
func (c *Client) Fork(
    ctx context.Context, name string, children []Child, options ...ForkOption,
) (*Forks, error)
```

Fork creates clones of a VM, each in its own process, which continue from the current state of its memory and disks. The VM is paused for some milliseconds. Its spec requires [Lifecycle.Forkable](#kiln.Lifecycle), and an overlay for each writable disk.

```go
forks, err := client.Fork(ctx, "web", []kiln.Child{
	{Name: "web-1", Socket: "/run/web-1.sock", VsockSocket: "/run/web-1.vsock"},
	{Name: "web-2", Socket: "/run/web-2.sock", VsockSocket: "/run/web-2.vsock"},
})
```

If Fork fails or its context ends, all children are killed and their files are removed. If the host cannot create some of the children, the others exist, and [ForkedChild.Err](#kiln.ForkedChild) contains the reason.

A request can contain 253 open files, which is enough for 60 children with two sockets and one overlay each. For more children, pause the VM and fork it several times.

If the parent has a [NetworkAutomatic](#kiln.NetworkAutomatic) or [NetworkUser](#kiln.NetworkUser) network, specify another one for each child. [CreateNetworks](#kiln.CreateNetworks) creates them.

<a name="kiln.Client.MergeUnlistedLayers"></a>
#### func (\*Client) MergeUnlistedLayers

```go
func (c *Client) MergeUnlistedLayers(
    ctx context.Context, name, disk, merged string,
) (*LayerCounts, error)
```

MergeUnlistedLayers merges the layers of a disk that its spec does not contain into a new file, and returns the numbers of the layers. They are former temporary overlays, which have no path, or come from a snapshot below a temporary overlay. The spec of the VM requires [Lifecycle.Forkable](#kiln.Lifecycle). The guest is paused briefly at the start, and runs during the merge.

If the spec contains no layers, [Client.UseMergedLayer](#kiln.Client.UseMergedLayer) can replace the layers with this file. Otherwise, merge the file with the layers in the spec first. The command "kiln disk merge --vm" performs all steps.

Only the current user can read the file. No file remains after an error, or if the disk has no such layers.

<a name="kiln.Client.Metrics"></a>
#### func (\*Client) Metrics

```go
func (c *Client) Metrics(ctx context.Context) (string, error)
```

Metrics returns what the VMs do, in the text format of Prometheus. What the numbers mean is in [https://github.com/konradasb/kiln/blob/main/docs/metrics.md](https://github.com/konradasb/kiln/blob/main/docs/metrics.md).

<a name="kiln.Client.Migrate"></a>
#### func (\*Client) Migrate

```go
func (c *Client) Migrate(
    ctx context.Context, name string, destination *Client, options ...MigrationOption,
) (*VM, error)
```

Migrate migrates a VM to the process of another client, which must have no VM yet, and returns the stopped VM. The guest runs while its memory is copied, except for a short pause at the end. On success, the VM runs at the destination, and this process has a stopped VM with the reason [StopMigrated](#kiln.StopMigrated).

The destination can be on another host, but the VM must be on this one. All disks must be on storage that both hosts share, except the contents of temporary overlays and of the overlays in [WithCopiedOverlays](#kiln.WithCopiedOverlays), which are copied. [WithOverrides](#kiln.WithOverrides) specifies the settings that differ at the destination, such as the paths of sockets. For a destination on another host, all data passes through this program, which must exist until the end.

The end of the context cancels the migration. If it is too late for that, Migrate waits for the outcome for up to 15 s, and returns it. Without a response, the error is [ErrMigrationOutcomeUnknown](#kiln.ErrMigrationOutcomeUnknown), and also matches the cause of the context.

After an error, the guest continues to run at the source, except if the error is [ErrMigrationOutcomeUnknown](#kiln.ErrMigrationOutcomeUnknown) or [ErrInterrupted](#kiln.ErrInterrupted). The guest may then run at the destination.

<a name="kiln.Client.Pause"></a>
#### func (\*Client) Pause

```go
func (c *Client) Pause(ctx context.Context, name string) (*VM, error)
```

Pause pauses a running VM. Its devices complete outstanding requests.

<a name="kiln.Client.ReclaimMemory"></a>
#### func (\*Client) ReclaimMemory

```go
func (c *Client) ReclaimMemory(ctx context.Context, name string) (ByteSize, error)
```

ReclaimMemory reclaims all free memory of a guest, for example before a snapshot or a fork. It returns the amount of host memory that was freed, which is zero if the driver of the guest has no free page hinting. The guest must be running and have a balloon.

<a name="kiln.Client.RecordWorkingSet"></a>
#### func (\*Client) RecordWorkingSet

```go
func (c *Client) RecordWorkingSet(
    ctx context.Context, name, directory string,
) (*WorkingSet, error)
```

RecordWorkingSet records the memory that a VM has accessed since it was restored from the snapshot in a directory, and adds this working set to the snapshot. It reduces the startup time of later restores. The VM continues to run.

One recording is sufficient. Use a VM that was restored and has just performed the typical first operations of later VMs.

<a name="kiln.Client.RemoveDisk"></a>
#### func (\*Client) RemoveDisk

```go
func (c *Client) RemoveDisk(ctx context.Context, name, id string) error
```

RemoveDisk requests the guest to release a disk, and waits until it has done so. Unmount the file systems of the disk in the guest first.

An idle guest releases a disk within milliseconds, but a guest that is still booting may miss the request. The context should therefore have a deadline. The request stays in effect after the deadline, and another call notifies the guest again.

If the host could not write the last writes of the guest to the overlay of the disk, the error matches [ErrHostExhausted](#kiln.ErrHostExhausted). The guest has released the disk in this case.

<a name="kiln.Client.RemoveHostDevice"></a>
#### func (\*Client) RemoveHostDevice

```go
func (c *Client) RemoveHostDevice(ctx context.Context, name, id string) error
```

RemoveHostDevice requests the guest to release a PCI device of the host, and waits like [Client.RemoveDisk](#kiln.Client.RemoveDisk). The host can use the device again afterwards.

<a name="kiln.Client.RemoveNetwork"></a>
#### func (\*Client) RemoveNetwork

```go
func (c *Client) RemoveNetwork(ctx context.Context, name, id string) error
```

RemoveNetwork requests the guest to release a network card, and waits like [Client.RemoveDisk](#kiln.Client.RemoveDisk).

<a name="kiln.Client.RemovePmem"></a>
#### func (\*Client) RemovePmem

```go
func (c *Client) RemovePmem(ctx context.Context, name, id string) error
```

RemovePmem requests the guest to release a pmem device, and waits like [Client.RemoveDisk](#kiln.Client.RemoveDisk). Unmount its file system in the guest first. The image on the host remains.

<a name="kiln.Client.RemoveShare"></a>
#### func (\*Client) RemoveShare

```go
func (c *Client) RemoveShare(ctx context.Context, name, tag string) error
```

RemoveShare requests the guest to release the shared directory with this tag, and waits like [Client.RemoveDisk](#kiln.Client.RemoveDisk). Unmount the directory in the guest first. The files on the host remain.

<a name="kiln.Client.RemoveVhostUser"></a>
#### func (\*Client) RemoveVhostUser

```go
func (c *Client) RemoveVhostUser(ctx context.Context, name, id string) error
```

RemoveVhostUser requests the guest to release a vhost-user device, and waits like [Client.RemoveDisk](#kiln.Client.RemoveDisk). Kiln closes the connection to the back end after the removal.

<a name="kiln.Client.ResizeDisk"></a>
#### func (\*Client) ResizeDisk

```go
func (c *Client) ResizeDisk(ctx context.Context, name, disk string, size ByteSize) error
```

ResizeDisk changes the size of a disk with [Client.Update](#kiln.Client.Update), and notifies the guest. The guest sees the new size immediately. Its file system must be resized separately, for example with resize2fs.

<a name="kiln.Client.ResizeMemory"></a>
#### func (\*Client) ResizeMemory

```go
func (c *Client) ResizeMemory(ctx context.Context, name string, size ByteSize) error
```

ResizeMemory requests a memory size with [Client.Update](#kiln.Client.Update), and waits until the guest has reached it. A guest receives memory within milliseconds, but may take long to release it, or never release memory that it cannot free. The context should therefore have a deadline. The request stays in effect after the deadline.

<a name="kiln.Client.ResizeVCPUs"></a>
#### func (\*Client) ResizeVCPUs

```go
func (c *Client) ResizeVCPUs(ctx context.Context, name string, count int) error
```

ResizeVCPUs requests a number of vCPUs with [Client.Update](#kiln.Client.Update), and waits until the guest has it. A guest may use additional vCPUs at once, but the kernel of a Linux guest does not schedule programs on them before they are online. The guest agent brings them online. A guest may take long to release vCPUs, or never release them. The context should therefore have a deadline. The request stays in effect after the deadline.

<a name="kiln.Client.Restore"></a>
#### func (\*Client) Restore

```go
func (c *Client) Restore(
    ctx context.Context, directory string, options ...RestoreOption,
) (*VM, error)
```

Restore restores a VM from the snapshot in a directory, whose path must be absolute. The process of this client must not have a VM yet.

The VM has the name and the paths of the saved one, except for those in [WithOverrides](#kiln.WithOverrides). A snapshot can be restored any number of times, if each VM has its own overlays, networks and sockets.

In place of a directory, the path can be that of a file or a named pipe with a stream of [Client.StreamSnapshot](#kiln.Client.StreamSnapshot). "/dev/fd/N" is an open directory or file of this program. A stream must be a full snapshot in which each disk has a temporary overlay, and is read to its end before the VM exists.

<a name="kiln.Client.Resume"></a>
#### func (\*Client) Resume

```go
func (c *Client) Resume(ctx context.Context, name string) (*VM, error)
```

Resume resumes a paused VM.

<a name="kiln.Client.Run"></a>
#### func (\*Client) Run

```go
func (c *Client) Run(ctx context.Context, spec Spec, options ...CreateOption) (*VM, error)
```

Run creates a VM and starts it.

<a name="kiln.Client.Shutdown"></a>
#### func (\*Client) Shutdown

```go
func (c *Client) Shutdown(ctx context.Context, name string) (*VM, error)
```

Shutdown presses the ACPI power button of a VM. The guest may take its time or ignore the request. [Client.Wait](#kiln.Client.Wait) waits until the VM has stopped.

<a name="kiln.Client.Snapshot"></a>
#### func (\*Client) Snapshot

```go
func (c *Client) Snapshot(
    ctx context.Context, name, directory string, options ...SnapshotOption,
) (snapshot *Snapshot, err error)
```

Snapshot saves a VM to a new directory. The guest runs while its memory and disks are copied, except for a short pause, and the snapshot contains the state at that pause. Snapshot returns when the snapshot is on disk. [Client.Restore](#kiln.Client.Restore) restores it in another process.

This program creates the files and passes them to the process of the VM, which can therefore belong to another user or have no access to files. The files are removed if Snapshot fails or the context ends. The end of the context cancels the snapshot, and a VM that was paused for it resumes at once. A snapshot contains all secrets of the guest, so only this user can read it.

The directory is always on the host of this program, even if the VM is on another host. A remote VM is paused until all data has arrived.

<a name="kiln.Client.Socket"></a>
#### func (\*Client) Socket

```go
func (c *Client) Socket() string
```

Socket returns the path of the socket. It is empty for a remote client.

<a name="kiln.Client.Start"></a>
#### func (\*Client) Start

```go
func (c *Client) Start(ctx context.Context, name string) (*VM, error)
```

Start starts a new or stopped VM.

<a name="kiln.Client.Stop"></a>
#### func (\*Client) Stop

```go
func (c *Client) Stop(ctx context.Context, name string) (*VM, error)
```

Stop kills a VM immediately, without a shutdown of the guest. The VM still exists and can be started again.

<a name="kiln.Client.StreamSnapshot"></a>
#### func (\*Client) StreamSnapshot

```go
func (c *Client) StreamSnapshot(
    ctx context.Context, name string, output *os.File, options ...SnapshotOption,
) (*Snapshot, error)
```

StreamSnapshot writes a snapshot of a VM to a pipe, a stream socket or a regular file. The VM is paused until output has accepted all of the snapshot, and then resumes if it was running. The process of the VM writes to output directly.

The reader can store the stream with "kiln snapshot receive", or restore it by a path such as "/dev/fd/5" with [Client.Restore](#kiln.Client.Restore). If this fails or the context ends, the stream is incomplete, and both refuse it. A success does not mean that the reader has stored the snapshot.

If the VM is on another host, this program writes to output.

The caller closes output. A reader sees the end of a pipe only after that.

<a name="kiln.Client.Update"></a>
#### func (\*Client) Update

```go
func (c *Client) Update(ctx context.Context, name string, update Update) (*VM, error)
```

Update changes the settings of a VM, and returns the VM. Later snapshots contain the changes, and they persist across reboots of the guest. Only the deadline of a stopped VM can change.

<a name="kiln.Client.UseMergedLayer"></a>
#### func (\*Client) UseMergedLayer

```go
func (c *Client) UseMergedLayer(
    ctx context.Context, name, disk string, count int, merged string,
) (*VM, error)
```

UseMergedLayer replaces the lowest count layers of the disk with this ID with the merged layer in a file, and returns the VM. The content of the disk stays the same. The spec of the VM requires [Lifecycle.Forkable](#kiln.Lifecycle), and the guest is paused during the replacement.

The command "kiln disk merge" creates such a file from the lowest layers in the spec, also while the VM is running. The file can also contain the layers of [Client.MergeUnlistedLayers](#kiln.Client.MergeUnlistedLayers).

<a name="kiln.Client.VM"></a>
#### func (\*Client) VM

```go
func (c *Client) VM(ctx context.Context, name string) (*VM, error)
```

VM returns the VM with this name. If it does not exist, the error is [ErrVMNotFound](#kiln.ErrVMNotFound).

<a name="kiln.Client.VMs"></a>
#### func (\*Client) VMs

```go
func (c *Client) VMs(ctx context.Context) ([]VM, error)
```

VMs returns all VMs of the process, which are at most one.

<a name="kiln.Client.Version"></a>
#### func (\*Client) Version

```go
func (c *Client) Version(ctx context.Context) (*Version, error)
```

Version returns the version of Kiln and the features that it supports.

<a name="kiln.Client.Wait"></a>
#### func (\*Client) Wait

```go
func (c *Client) Wait(ctx context.Context, name string) (*Stop, error)
```

Wait waits until a VM has stopped, and returns the reason. It returns immediately if the VM has already stopped.

<a name="kiln.Client.WithTraceContext"></a>
#### func (\*Client) WithTraceContext

```go
func (c *Client) WithTraceContext(traceparent string) *Client
```

WithTraceContext returns a client for the same process whose requests belong to a trace of OpenTelemetry. The argument is the context of the current span, in the format of the HTTP header "traceparent" of W3C Trace Context. An invalid value has no effect, as the specification requires. How the kiln process exports its spans is in [https://github.com/konradasb/kiln/blob/main/docs/tracing.md](https://github.com/konradasb/kiln/blob/main/docs/tracing.md).

<a name="kiln.Cmd"></a>
### type Cmd

Cmd is a command in a guest, modelled on [os/exec.Cmd](https://pkg.go.dev/os/exec#Cmd). Create one with [Agent.Command](#kiln.Agent.Command), set its fields, and call Run, Output, CombinedOutput or Start. A Cmd cannot be reused.

```go
type Cmd struct {
    // Args contains the program, as a path or a name to look up in PATH, and its
    // arguments. Pipes and variables require a shell: "sh", "-c", "ls | wc -l".
    Args []string

    // Env contains environment variables in addition to PATH, HOME, USER, LOGNAME
    // and TERM, which the agent sets.
    Env map[string]string

    // Dir is the working directory. The default is the home directory of the user.
    Dir string

    // User is the user in the guest: a name or an ID, optionally with a group,
    // such as "1000:1000". The default is root.
    User string

    // Terminal gives the command a terminal of this size. All output is then
    // written to Stdout.
    Terminal *TerminalSize

    // Stdin is the standard input. If it is nil, there is no input. Wait does not
    // wait until all of Stdin has been read. If a read fails, the input ends there,
    // and Wait returns the error of a command that was successful otherwise.
    Stdin io.Reader

    // Stdout and Stderr receive the output. If one is nil, its output is
    // discarded. They can be the same writer, because at most one goroutine at a
    // time writes to them.
    Stdout, Stderr io.Writer

    // MaxOutput is the maximum size of the standard output and the standard error
    // together, without discarded output. If the command writes more, it is killed,
    // and the error matches [ErrGuestDataTooLarge]. The default is 16 MiB for Output
    // and CombinedOutput, which keep the output in memory, and unlimited for Run and
    // Start.
    MaxOutput ByteSize
    // contains filtered or unexported fields
}
```

<a name="kiln.Cmd.CombinedOutput"></a>
#### func (\*Cmd) CombinedOutput

```go
func (c *Cmd) CombinedOutput(ctx context.Context) ([]byte, error)
```

CombinedOutput runs the command, and returns its standard output and its standard error together, even with an error.

<a name="kiln.Cmd.Output"></a>
#### func (\*Cmd) Output

```go
func (c *Cmd) Output(ctx context.Context) ([]byte, error)
```

Output runs the command, and returns its standard output, even with an error.

<a name="kiln.Cmd.Resize"></a>
#### func (\*Cmd) Resize

```go
func (c *Cmd) Resize(size TerminalSize) error
```

Resize changes the size of the terminal.

<a name="kiln.Cmd.Run"></a>
#### func (\*Cmd) Run

```go
func (c *Cmd) Run(ctx context.Context) error
```

Run runs the command and waits until it has ended. The error is an [\*ExitError](#kiln.ExitError) if the command was unsuccessful, and an [\*AgentError](#kiln.AgentError) if it could not be started. If the context ends, all processes of the command are killed, except those that have created a session of their own.

<a name="kiln.Cmd.Signal"></a>
#### func (\*Cmd) Signal

```go
func (c *Cmd) Signal(signal syscall.Signal) error
```

Signal sends a signal to the command. It has no effect if the command has ended. While the command does not read its input, the signal waits behind this input.

The signal has the number of this host, such as [syscall.SIGUSR1](https://pkg.go.dev/syscall#SIGUSR1). The function fails for zero, for real-time signals, and for signals that Linux does not have.

<a name="kiln.Cmd.Start"></a>
#### func (\*Cmd) Start

```go
func (c *Cmd) Start(ctx context.Context) error
```

Start starts the command. If the program does not exist, Wait returns the error.

<a name="kiln.Cmd.Wait"></a>
#### func (\*Cmd) Wait

```go
func (c *Cmd) Wait() error
```

Wait waits until the command has ended and all of its output is written.

<a name="kiln.CreateOption"></a>
### type CreateOption

CreateOption is an option of [Client.Create](#kiln.Client.Create) and [Client.Run](#kiln.Client.Run).

```go
type CreateOption interface {
    // contains filtered or unexported methods
}
```

<a name="kiln.Credentials"></a>
### type Credentials

Credentials are the PEM files of a client on another host. The document docs/remote-access.md in Kiln's repository describes how to create them.

```go
type Credentials struct {
    // Certificate is the certificate chain of the client, starting with its own
    // certificate.
    Certificate string

    // Key is the private key of the client's certificate.
    Key string

    // HostAuthority contains the certificates of the authorities that sign host
    // certificates. The client trusts no other authority, not even those of the
    // operating system.
    HostAuthority string
}
```

<a name="kiln.Deadline"></a>
### type Deadline

Deadline is a time limit that a client must extend before it passes. A deadline without any field has no effect, and removes an existing one.

```go
type Deadline struct {
    // AfterMS is the time until the deadline, in milliseconds. It counts from the
    // creation of the VM in its process, or from the last change of the deadline,
    // and includes the time during which the host is suspended.
    AfterMS int64 `json:"after_ms,omitempty"`

    // Action is what happens when the deadline passes.
    Action DeadlineAction `json:"action,omitempty"`
}
```

<a name="kiln.DeadlineAction"></a>
### type DeadlineAction

DeadlineAction is what happens to a VM whose deadline passes. In both cases, the VM cannot run again until a client extends or removes the deadline.

```go
type DeadlineAction string
```

<a name="kiln.DeadlinePause"></a><a name="kiln.DeadlineStop"></a>

The actions of a deadline.

```go
const (
    // DeadlinePause pauses the VM.
    DeadlinePause DeadlineAction = "pause"

    // DeadlineStop kills the VM.
    DeadlineStop DeadlineAction = "stop"
)
```

<a name="kiln.Disk"></a>
### type Disk

Disk is a disk of a VM.

```go
type Disk struct {
    // ID is the ID of the disk. The default for the first disk is "disk0".
    ID  string `json:"id,omitempty"`

    // Path is the path of the disk image or block device. With Server, it is the
    // path of the Unix socket of the disk server.
    Path string `json:"path"`

    // Server contains the settings of a disk server, a program that fetches the
    // disk image on demand while the guest runs. The guest cannot write to the
    // image, so the disk requires an overlay or ReadOnly.
    Server *DiskServer `json:"server,omitempty"`

    // Size is the minimum size of a disk with an overlay, which can be larger than
    // its image. The part beyond the end of the image initially contains zeros.
    // The default is the size of the image. If the overlay already has a larger
    // disk, for example after a resize, that size applies.
    Size ByteSize `json:"size,omitempty"`

    // Format is the format of the disk image. It is never detected automatically.
    // The guest cannot write to an image that is not raw, so the disk requires an
    // overlay or ReadOnly.
    Format DiskFormat `json:"format,omitempty"`

    // ReferencedFiles contains all further files of an image that is not raw, such
    // as the backing files of a qcow2 image. Kiln opens no file that only the
    // image names. A name in the image selects the file with the same file name.
    ReferencedFiles []string `json:"referenced_files,omitempty"`

    // ReadOnly makes the disk read-only for the guest.
    ReadOnly bool `json:"read_only,omitempty"`

    // DirectIO makes the disk bypass the page cache of the host, with its image,
    // its overlay and its layers. The memory use of the host is then predictable,
    // but repeated reads reach the storage. The files must not be on a tmpfs or
    // come from a disk server.
    DirectIO bool `json:"direct_io,omitempty"`

    // Queues is the number of queues for requests. The default is one. With
    // several queues, the vCPUs of the guest send requests in parallel, and the
    // threads of IO.Workers serve them. All queues share the rate limits.
    Queues int `json:"queues,omitempty"`

    // Overlay is the path of a file that receives all writes of the guest, while
    // the disk image stays unchanged. Several VMs can therefore share a disk
    // image. A missing or empty file is a new overlay.
    Overlay string `json:"overlay,omitempty"`

    // TemporaryOverlay is the directory for an unnamed overlay that is deleted
    // with the VM. It excludes Overlay.
    TemporaryOverlay string `json:"temporary_overlay,omitempty"`

    // Layers contains the overlays between the disk image and the current overlay,
    // which forks of the VM have frozen, oldest first. An entry "SOCKET/IMAGE",
    // where SOCKET is the socket of LayerServer, is an image of this server.
    Layers []string `json:"layers,omitempty"`

    // LayerServer is the disk server that provides layers on demand.
    LayerServer *LayerServer `json:"layer_server,omitempty"`

    // RateLimit limits the reads and writes of the guest. A flush counts as an
    // operation without bytes.
    RateLimit *RateLimit `json:"rate_limit,omitempty"`

    // RateLimitGroup is the name of a shared rate limit in the RateLimits of the
    // [Spec]. It applies in addition to RateLimit.
    RateLimitGroup string `json:"rate_limit_group,omitempty"`
}
```

<a name="kiln.DiskFormat"></a>
### type DiskFormat

DiskFormat is the format of a disk image.

```go
type DiskFormat string
```

<a name="kiln.DiskRaw"></a><a name="kiln.DiskQcow2"></a><a name="kiln.DiskVHD"></a><a name="kiln.DiskVHDX"></a><a name="kiln.DiskVMDK"></a>

The formats of disk images.

```go
const (
    // DiskRaw is a raw disk image, which is the default.
    DiskRaw DiskFormat = "raw"

    // DiskQcow2 is the format of QEMU.
    DiskQcow2 DiskFormat = "qcow2"

    // DiskVHD is the format of Virtual PC, older versions of Hyper-V, and Azure.
    DiskVHD DiskFormat = "vhd"

    // DiskVHDX is the format of Hyper-V.
    DiskVHDX DiskFormat = "vhdx"

    // DiskVMDK is the format of VMware.
    DiskVMDK DiskFormat = "vmdk"
)
```

<a name="kiln.DiskOverrides"></a>
### type DiskOverrides

DiskOverrides contains the host side of a disk.

```go
type DiskOverrides struct {
    // Path is the path of the disk image or block device. Its content and size
    // must be the same as when the VM was saved.
    Path string `json:"path,omitempty"`

    // Overlay is the path of the overlay, if the disk has one. If the snapshot
    // contains the writes to the disk, the overlay must be new or empty. Otherwise
    // it must be the overlay of the saved VM in its state at that time, or a copy
    // of it.
    Overlay string `json:"overlay,omitempty"`

    // TemporaryOverlay is the directory for a new overlay that is deleted with the
    // VM. The snapshot must contain the writes to the disk.
    TemporaryOverlay string `json:"temporary_overlay,omitempty"`

    // Layers contains all layers below the overlay that are not in a snapshot. Nil
    // leaves them unchanged.
    Layers []string `json:"layers,omitzero"`

    // LayerServer replaces the disk server of the layers. Layers that came from the
    // former server then come from this one, under the same names.
    LayerServer *LayerServer `json:"layer_server,omitempty"`

    // ReferencedFiles contains all further files of an image that is not raw, such
    // as backing files. Nil leaves them unchanged.
    ReferencedFiles []string `json:"referenced_files,omitzero"`

    // DirectIO determines whether the disk bypasses the page cache of the host. The
    // default is the setting of the saved VM. The files of a snapshot on a tmpfs
    // require false.
    DirectIO *bool `json:"direct_io,omitempty"`

    // RateLimit limits the reads and writes of the guest.
    RateLimit *RateLimit `json:"rate_limit,omitempty"`

    // RateLimitGroup is the name of a shared rate limit.
    RateLimitGroup string `json:"rate_limit_group,omitempty"`
}
```

<a name="kiln.DiskServer"></a>
### type DiskServer

DiskServer describes a disk image that a disk server fetches on demand.

```go
type DiskServer struct {
    // Image is the name of the disk image. Only the server interprets it.
    Image string `json:"image"`

    // TimeoutMS is the time that a read of the guest waits for the server, in
    // milliseconds. The same limit applies to the first connection to the server.
    // The default is one minute.
    TimeoutMS int64 `json:"timeout_ms,omitempty"`

    // OnTimeout is the action if a read exceeds the timeout.
    OnTimeout OnDiskTimeout `json:"on_timeout,omitempty"`
}
```

<a name="kiln.DiskUpdate"></a>
### type DiskUpdate

DiskUpdate contains the new settings of a disk.

```go
type DiskUpdate struct {
    // Size is the new size, a multiple of 512 bytes. A disk with an overlay can
    // only grow. Without an overlay, Kiln extends a smaller file if the disk is
    // writable, and any other backing store must already have this size.
    Size *ByteSize `json:"size,omitempty"`

    // RateLimit limits the reads and writes of the guest. A limit without any
    // field removes the limit.
    RateLimit *RateLimit `json:"rate_limit,omitempty"`
}
```

<a name="kiln.Dump"></a>
### type Dump

Dump describes a crash dump.

```go
type Dump struct {
    // Kernel is the release of the Linux kernel in the guest, such as "6.18.53".
    // Debuggers need exactly this kernel with its debug information. It is empty
    // if the memory of the guest does not contain the description of a kernel,
    // for example before the guest has booted.
    Kernel string `json:"kernel,omitempty"`
}
```

<a name="kiln.Error"></a>
### type Error

Error is an error that Kiln has reported. It matches its [ErrorCode](#kiln.ErrorCode) with [errors.Is](https://pkg.go.dev/errors#Is).

```go
type Error struct {
    // Code is the stable error code.
    Code ErrorCode `json:"code"`

    // Title is a short description of the code.
    Title string `json:"title"`

    // Detail describes the failed operation and the cause.
    Detail string `json:"detail"`

    // Fix describes how to fix the error, if this is specific to the request.
    Fix string `json:"fix,omitempty"`

    // Pointer refers to the invalid field of the request, as a JSON Pointer.
    Pointer string `json:"pointer,omitempty"`

    // URL is the address of the documentation of the code.
    URL string `json:"type"`

    // Status is the HTTP status of the response.
    Status int `json:"status"`
}
```

<a name="kiln.Error.Error"></a>
#### func (\*Error) Error

```go
func (e *Error) Error() string
```

Error returns the detail, the fix and the code.

<a name="kiln.Error.Is"></a>
#### func (\*Error) Is

```go
func (e *Error) Is(target error) bool
```

Is returns whether target is the code of this error.

<a name="kiln.ErrorCode"></a>
### type ErrorCode

ErrorCode is the stable code of an error of Kiln. The meaning of a code never changes. The type implements error, for use with [errors.Is](https://pkg.go.dev/errors#Is).

```go
type ErrorCode string
```

<a name="kiln.ErrKVMNotAllowed"></a><a name="kiln.ErrNoKVM"></a><a name="kiln.ErrKVMTooOld"></a><a name="kiln.ErrHostExhausted"></a><a name="kiln.ErrNoIOUring"></a><a name="kiln.ErrAPISocketNotMade"></a><a name="kiln.ErrRuntimeDirectoryNotUsable"></a><a name="kiln.ErrProcessNotStarted"></a><a name="kiln.ErrHostPageSize"></a><a name="kiln.ErrUnknownField"></a><a name="kiln.ErrGuestMemoryTooSmall"></a><a name="kiln.ErrInvalidKernelArguments"></a><a name="kiln.ErrInvalidSpecSyntax"></a><a name="kiln.ErrInvalidValue"></a><a name="kiln.ErrMissingField"></a><a name="kiln.ErrSpecNotRead"></a><a name="kiln.ErrStateNotAllowed"></a><a name="kiln.ErrVMNotFound"></a><a name="kiln.ErrVMExists"></a><a name="kiln.ErrAmbiguousName"></a><a name="kiln.ErrNameTaken"></a><a name="kiln.ErrProcessGone"></a><a name="kiln.ErrProcessNotAnswering"></a><a name="kiln.ErrNoConsole"></a><a name="kiln.ErrConsoleFull"></a><a name="kiln.ErrNoBalloon"></a><a name="kiln.ErrNoVsock"></a><a name="kiln.ErrNotHotpluggable"></a><a name="kiln.ErrDeviceNotFound"></a><a name="kiln.ErrDeviceExists"></a><a name="kiln.ErrDebuggerAttached"></a><a name="kiln.ErrDeadlinePassed"></a><a name="kiln.ErrDiskNotOpened"></a><a name="kiln.ErrNotADisk"></a><a name="kiln.ErrDiskInUse"></a><a name="kiln.ErrNoTap"></a><a name="kiln.ErrTapInUse"></a><a name="kiln.ErrTapNotAllowed"></a><a name="kiln.ErrVsockSocketNotMade"></a><a name="kiln.ErrKernelNotRead"></a><a name="kiln.ErrKernelNotSupported"></a><a name="kiln.ErrConsoleNotOpened"></a><a name="kiln.ErrNetworkNotMade"></a><a name="kiln.ErrDiskEmpty"></a><a name="kiln.ErrOverlayNotUsable"></a><a name="kiln.ErrDiskSizeNotPossible"></a><a name="kiln.ErrUserNetworkNotMade"></a><a name="kiln.ErrDescriptorNotPassed"></a><a name="kiln.ErrCPUProfileNotMet"></a><a name="kiln.ErrShareNotServed"></a><a name="kiln.ErrNestedVirtualizationNotOffered"></a><a name="kiln.ErrVhostNotOffered"></a><a name="kiln.ErrBackEndNotUsable"></a><a name="kiln.ErrImageSizeNotSupported"></a><a name="kiln.ErrDiskNotServed"></a><a name="kiln.ErrPanicDumpNotOpened"></a><a name="kiln.ErrImageNotUsable"></a><a name="kiln.ErrHostDeviceNotFound"></a><a name="kiln.ErrHostDeviceNotReady"></a><a name="kiln.ErrHostDeviceNotUsable"></a><a name="kiln.ErrLockedMemoryLimit"></a><a name="kiln.ErrAddressesTooShort"></a><a name="kiln.ErrPanicSnapshotNotOpened"></a><a name="kiln.ErrStateNotRestorable"></a><a name="kiln.ErrSnapshotInProgress"></a><a name="kiln.ErrSnapshotNotWritten"></a><a name="kiln.ErrSnapshotInterrupted"></a><a name="kiln.ErrSnapshotNotRead"></a><a name="kiln.ErrSnapshotDamaged"></a><a name="kiln.ErrSnapshotFormatNotSupported"></a><a name="kiln.ErrMemoryNotServed"></a><a name="kiln.ErrChangesUnknown"></a><a name="kiln.ErrSnapshotParentMissing"></a><a name="kiln.ErrNotForkable"></a><a name="kiln.ErrDeviceNotForkable"></a><a name="kiln.ErrDiskNotSaveable"></a><a name="kiln.ErrWorkingSetUnknown"></a><a name="kiln.ErrStreamNotRestorable"></a><a name="kiln.ErrHiddenByBackEnd"></a><a name="kiln.ErrImageLost"></a><a name="kiln.ErrMigrationInterrupted"></a><a name="kiln.ErrMigrationNotSupported"></a><a name="kiln.ErrMigrationRefused"></a><a name="kiln.ErrMigrationPauseTooLong"></a><a name="kiln.ErrMigrationOutcomeUnknown"></a><a name="kiln.ErrMalformedRequest"></a><a name="kiln.ErrNoSuchPath"></a><a name="kiln.ErrMethodNotAllowed"></a><a name="kiln.ErrRequestTooLarge"></a><a name="kiln.ErrUpgradeRequired"></a><a name="kiln.ErrJailNeedsRoot"></a><a name="kiln.ErrJailRootNotUsable"></a><a name="kiln.ErrJailControlGroupNotUsable"></a><a name="kiln.ErrJailNamespaceNotEntered"></a><a name="kiln.ErrJailRightsNotDropped"></a><a name="kiln.ErrGuestStuck"></a><a name="kiln.ErrGuestShutDown"></a><a name="kiln.ErrDeviceStuck"></a><a name="kiln.ErrAgentNotReached"></a><a name="kiln.ErrAgentRefused"></a><a name="kiln.ErrFilesNotCopied"></a><a name="kiln.ErrGuestPanicked"></a><a name="kiln.ErrDeviceNotReleased"></a><a name="kiln.ErrAgentTooOld"></a><a name="kiln.ErrGuestDataTooLarge"></a><a name="kiln.ErrProgramNotStarted"></a><a name="kiln.ErrAddressNotUsable"></a><a name="kiln.ErrCertificateNotUsable"></a><a name="kiln.ErrHostNotReached"></a><a name="kiln.ErrNotPossibleRemotely"></a><a name="kiln.ErrAccessDenied"></a><a name="kiln.ErrContainerImageNotFound"></a><a name="kiln.ErrContainerImageNotUsable"></a><a name="kiln.ErrImageStoreNotUsable"></a><a name="kiln.ErrContainerImageInUse"></a><a name="kiln.ErrBootFilesNotFound"></a><a name="kiln.ErrContainerImagePlatform"></a><a name="kiln.ErrRegistryContentWrong"></a><a name="kiln.ErrRegistryAccessDenied"></a><a name="kiln.ErrRegistryRateLimit"></a><a name="kiln.ErrRegistryNotReachable"></a><a name="kiln.ErrRegistryResponse"></a><a name="kiln.ErrInternal"></a>

The error codes that this version of the package knows. The file docs/errors.md in the repository of Kiln and the command "kiln explain" describe the causes and the fix of each.

```go
const (
    // ErrKVMNotAllowed: the user may not open `/dev/kvm`.
    ErrKVMNotAllowed ErrorCode = "KILN-E0101"

    // ErrNoKVM: `/dev/kvm` does not exist.
    ErrNoKVM ErrorCode = "KILN-E0102"

    // ErrKVMTooOld: KVM lacks a capability.
    ErrKVMTooOld ErrorCode = "KILN-E0103"

    // ErrHostExhausted: the host has reached a limit for memory, threads or open
    // files.
    ErrHostExhausted ErrorCode = "KILN-E0104"

    // ErrNoIOUring: the kernel refused to set up `io_uring` for a disk.
    ErrNoIOUring ErrorCode = "KILN-E0105"

    // ErrAPISocketNotMade: the API socket cannot be created.
    ErrAPISocketNotMade ErrorCode = "KILN-E0106"

    // ErrRuntimeDirectoryNotUsable: the runtime directory of the user cannot be
    // used.
    ErrRuntimeDirectoryNotUsable ErrorCode = "KILN-E0107"

    // ErrProcessNotStarted: the process of a background VM did not start.
    ErrProcessNotStarted ErrorCode = "KILN-E0108"
    // ErrHostPageSize: the kernel of the host has pages of another size than 4
    // KiB.
    ErrHostPageSize ErrorCode = "KILN-E0109"

    // ErrUnknownField: the spec has an unknown field.
    ErrUnknownField ErrorCode = "KILN-E0201"

    // ErrGuestMemoryTooSmall: the kernel or the initramfs does not fit in guest
    // memory.
    ErrGuestMemoryTooSmall ErrorCode = "KILN-E0202"

    // ErrInvalidKernelArguments: the kernel arguments are too long, or contain a
    // null byte.
    ErrInvalidKernelArguments ErrorCode = "KILN-E0203"

    // ErrInvalidSpecSyntax: the spec is not valid TOML or JSON.
    ErrInvalidSpecSyntax ErrorCode = "KILN-E0204"

    // ErrInvalidValue: a spec field has an invalid value.
    ErrInvalidValue ErrorCode = "KILN-E0205"

    // ErrMissingField: a required spec field is missing.
    ErrMissingField ErrorCode = "KILN-E0206"

    // ErrSpecNotRead: the spec file cannot be read.
    ErrSpecNotRead ErrorCode = "KILN-E0207"

    // ErrStateNotAllowed: the operation is not possible in the current state of
    // the VM.
    ErrStateNotAllowed ErrorCode = "KILN-E0301"

    // ErrVMNotFound: no VM has this name.
    ErrVMNotFound ErrorCode = "KILN-E0302"

    // ErrVMExists: the process already has another VM.
    ErrVMExists ErrorCode = "KILN-E0303"

    // ErrAmbiguousName: a name prefix matches several VMs.
    ErrAmbiguousName ErrorCode = "KILN-E0304"

    // ErrNameTaken: a VM with this name already exists.
    ErrNameTaken ErrorCode = "KILN-E0305"

    // ErrProcessGone: the process of a VM ended without removing the VM.
    ErrProcessGone ErrorCode = "KILN-E0306"

    // ErrProcessNotAnswering: the process of a VM does not respond, or sends an
    // invalid response.
    ErrProcessNotAnswering ErrorCode = "KILN-E0307"

    // ErrNoConsole: the VM has no console.
    ErrNoConsole ErrorCode = "KILN-E0308"

    // ErrConsoleFull: the console has the maximum number of clients.
    ErrConsoleFull ErrorCode = "KILN-E0309"

    // ErrNoBalloon: the VM has no balloon.
    ErrNoBalloon ErrorCode = "KILN-E0310"

    // ErrNoVsock: the VM has no vsock device.
    ErrNoVsock ErrorCode = "KILN-E0311"

    // ErrNotHotpluggable: the VM was not created for hotplug.
    ErrNotHotpluggable ErrorCode = "KILN-E0312"

    // ErrDeviceNotFound: the VM has no device with this ID.
    ErrDeviceNotFound ErrorCode = "KILN-E0313"

    // ErrDeviceExists: the VM has another device with this ID.
    ErrDeviceExists ErrorCode = "KILN-E0314"

    // ErrDebuggerAttached: a debugger is attached to the VM.
    ErrDebuggerAttached ErrorCode = "KILN-E0315"

    // ErrDeadlinePassed: the deadline of a VM has passed.
    ErrDeadlinePassed ErrorCode = "KILN-E0316"

    // ErrDiskNotOpened: the file of a disk cannot be opened.
    ErrDiskNotOpened ErrorCode = "KILN-E0401"

    // ErrNotADisk: the path of a disk is neither a regular file nor a block
    // device.
    ErrNotADisk ErrorCode = "KILN-E0402"

    // ErrDiskInUse: another process uses a disk.
    ErrDiskInUse ErrorCode = "KILN-E0403"

    // ErrNoTap: the tap device does not exist.
    ErrNoTap ErrorCode = "KILN-E0404"

    // ErrTapInUse: another process uses a tap device.
    ErrTapInUse ErrorCode = "KILN-E0405"

    // ErrTapNotAllowed: the process lacks the permission to use a tap device.
    ErrTapNotAllowed ErrorCode = "KILN-E0406"

    // ErrVsockSocketNotMade: the vsock socket cannot be created.
    ErrVsockSocketNotMade ErrorCode = "KILN-E0407"

    // ErrKernelNotRead: the kernel or the initramfs cannot be read.
    ErrKernelNotRead ErrorCode = "KILN-E0408"

    // ErrKernelNotSupported: the format of the kernel is not supported.
    ErrKernelNotSupported ErrorCode = "KILN-E0409"

    // ErrConsoleNotOpened: the console output file cannot be opened.
    ErrConsoleNotOpened ErrorCode = "KILN-E0410"

    // ErrNetworkNotMade: a network for the VM cannot be created.
    ErrNetworkNotMade ErrorCode = "KILN-E0411"

    // ErrDiskEmpty: a disk has no content.
    ErrDiskEmpty ErrorCode = "KILN-E0412"

    // ErrOverlayNotUsable: the overlay of a disk is invalid, or belongs to another
    // disk.
    ErrOverlayNotUsable ErrorCode = "KILN-E0413"

    // ErrDiskSizeNotPossible: a disk of a running VM cannot be changed to the
    // requested size.
    ErrDiskSizeNotPossible ErrorCode = "KILN-E0414"

    // ErrUserNetworkNotMade: a userspace network for the VM cannot be created.
    ErrUserNetworkNotMade ErrorCode = "KILN-E0415"

    // ErrDescriptorNotPassed: the spec names a file descriptor that was not
    // passed.
    ErrDescriptorNotPassed ErrorCode = "KILN-E0416"

    // ErrCPUProfileNotMet: the host lacks a CPU feature of the CPU profile.
    ErrCPUProfileNotMet ErrorCode = "KILN-E0417"
    // ErrShareNotServed: a host directory cannot be shared with the guest.
    ErrShareNotServed ErrorCode = "KILN-E0418"
    // ErrNestedVirtualizationNotOffered: KVM on the host does not offer nested
    // virtualization.
    ErrNestedVirtualizationNotOffered ErrorCode = "KILN-E0419"
    // ErrVhostNotOffered: the host does not offer vhost-net to the VM.
    ErrVhostNotOffered ErrorCode = "KILN-E0420"
    // ErrBackEndNotUsable: the back end of a vhost-user device cannot be reached,
    // or does not support the device.
    ErrBackEndNotUsable ErrorCode = "KILN-E0421"
    // ErrImageSizeNotSupported: the size of a writable image of a pmem device is
    // not a multiple of 2 MiB.
    ErrImageSizeNotSupported ErrorCode = "KILN-E0422"
    // ErrDiskNotServed: the disk server does not provide the image of a disk.
    ErrDiskNotServed ErrorCode = "KILN-E0423"

    // ErrPanicDumpNotOpened: the file for the crash dump after a panic cannot be
    // used.
    ErrPanicDumpNotOpened ErrorCode = "KILN-E0424"

    // ErrImageNotUsable: the image of a disk is invalid in its format, or needs an
    // unsupported feature.
    ErrImageNotUsable ErrorCode = "KILN-E0425"

    // ErrHostDeviceNotFound: the host has no PCI device at an address.
    ErrHostDeviceNotFound ErrorCode = "KILN-E0426"

    // ErrHostDeviceNotReady: the host still uses a PCI device, or has no IOMMU for
    // it.
    ErrHostDeviceNotReady ErrorCode = "KILN-E0427"

    // ErrHostDeviceNotUsable: a PCI device of the host cannot be passed through.
    ErrHostDeviceNotUsable ErrorCode = "KILN-E0428"

    // ErrLockedMemoryLimit: the process may not lock the guest memory for PCI
    // devices.
    ErrLockedMemoryLimit ErrorCode = "KILN-E0429"

    // ErrAddressesTooShort: the guest memory exceeds the physical addresses of the
    // guest.
    ErrAddressesTooShort ErrorCode = "KILN-E0430"

    // ErrPanicSnapshotNotOpened: the directory for the snapshot after a panic
    // cannot be used.
    ErrPanicSnapshotNotOpened ErrorCode = "KILN-E0431"

    // ErrStateNotRestorable: a saved VM cannot be restored on this host, or at
    // all.
    ErrStateNotRestorable ErrorCode = "KILN-E0501"

    // ErrSnapshotInProgress: a snapshot of the VM is being written.
    ErrSnapshotInProgress ErrorCode = "KILN-E0502"

    // ErrSnapshotNotWritten: a snapshot cannot be written to its files.
    ErrSnapshotNotWritten ErrorCode = "KILN-E0503"

    // ErrSnapshotInterrupted: the VM ended while its snapshot was written.
    ErrSnapshotInterrupted ErrorCode = "KILN-E0504"

    // ErrSnapshotNotRead: a snapshot file cannot be read, or is not a snapshot
    // file.
    ErrSnapshotNotRead ErrorCode = "KILN-E0505"

    // ErrSnapshotDamaged: a snapshot is incomplete, or was modified.
    ErrSnapshotDamaged ErrorCode = "KILN-E0506"

    // ErrSnapshotFormatNotSupported: this version of Kiln does not support the
    // snapshot format.
    ErrSnapshotFormatNotSupported ErrorCode = "KILN-E0507"

    // ErrMemoryNotServed: the memory server of a VM did not provide its memory.
    ErrMemoryNotServed ErrorCode = "KILN-E0508"

    // ErrChangesUnknown: the changes since the parent of an incremental snapshot
    // are unknown.
    ErrChangesUnknown ErrorCode = "KILN-E0509"

    // ErrSnapshotParentMissing: the parent of a snapshot is missing.
    ErrSnapshotParentMissing ErrorCode = "KILN-E0510"

    // ErrNotForkable: the VM was not created as forkable.
    ErrNotForkable ErrorCode = "KILN-E0511"

    // ErrDeviceNotForkable: the VM has a device that its clones cannot share.
    ErrDeviceNotForkable ErrorCode = "KILN-E0512"

    // ErrDiskNotSaveable: a disk cannot be included in a snapshot, or must be
    // included.
    ErrDiskNotSaveable ErrorCode = "KILN-E0513"

    // ErrWorkingSetUnknown: the working set of a restored VM is unknown.
    ErrWorkingSetUnknown ErrorCode = "KILN-E0514"

    // ErrStreamNotRestorable: a VM cannot be restored directly from this snapshot
    // stream.
    ErrStreamNotRestorable ErrorCode = "KILN-E0515"

    // ErrHiddenByBackEnd: an operation needs state or memory writes that only a
    // vhost-user back end or a PCI device of the host knows.
    ErrHiddenByBackEnd ErrorCode = "KILN-E0516"

    // ErrImageLost: the image of a pmem device can no longer be read.
    ErrImageLost ErrorCode = "KILN-E0517"

    // ErrMigrationInterrupted: the connection between the hosts of a migration
    // ended early.
    ErrMigrationInterrupted ErrorCode = "KILN-E0518"

    // ErrMigrationNotSupported: the other side of a migration does not support
    // this kind of migration.
    ErrMigrationNotSupported ErrorCode = "KILN-E0519"

    // ErrMigrationRefused: the destination of a migration cannot run the VM.
    ErrMigrationRefused ErrorCode = "KILN-E0520"

    // ErrMigrationPauseTooLong: the guest writes too much memory for a migration
    // with a short pause.
    ErrMigrationPauseTooLong ErrorCode = "KILN-E0521"

    // ErrMigrationOutcomeUnknown: the connection ended during the handover of a
    // VM, so the VM may run on the destination.
    ErrMigrationOutcomeUnknown ErrorCode = "KILN-E0522"

    // ErrMalformedRequest: the request is not valid HTTP, or its content is
    // malformed.
    ErrMalformedRequest ErrorCode = "KILN-E0701"

    // ErrNoSuchPath: the API has no such path.
    ErrNoSuchPath ErrorCode = "KILN-E0702"

    // ErrMethodNotAllowed: the path does not support the method.
    ErrMethodNotAllowed ErrorCode = "KILN-E0703"

    // ErrRequestTooLarge: the request is too large.
    ErrRequestTooLarge ErrorCode = "KILN-E0704"

    // ErrUpgradeRequired: the path requires an HTTP upgrade.
    ErrUpgradeRequired ErrorCode = "KILN-E0705"

    // ErrJailNeedsRoot: creating a jail requires root.
    ErrJailNeedsRoot ErrorCode = "KILN-E0801"

    // ErrJailRootNotUsable: the directory cannot be used as a jail root.
    ErrJailRootNotUsable ErrorCode = "KILN-E0802"

    // ErrJailControlGroupNotUsable: the control group cannot be created,
    // configured or joined.
    ErrJailControlGroupNotUsable ErrorCode = "KILN-E0803"

    // ErrJailNamespaceNotEntered: the process cannot enter a namespace.
    ErrJailNamespaceNotEntered ErrorCode = "KILN-E0804"

    // ErrJailRightsNotDropped: the process cannot drop its privileges.
    ErrJailRightsNotDropped ErrorCode = "KILN-E0805"

    // ErrGuestStuck: a vCPU cannot continue.
    ErrGuestStuck ErrorCode = "KILN-E0901"

    // ErrGuestShutDown: a vCPU shut down after an unhandled fault (triple fault).
    ErrGuestShutDown ErrorCode = "KILN-E0902"

    // ErrDeviceStuck: a device does not complete an operation.
    ErrDeviceStuck ErrorCode = "KILN-E0903"

    // ErrAgentNotReached: the guest agent does not respond.
    ErrAgentNotReached ErrorCode = "KILN-E0904"

    // ErrAgentRefused: the guest agent cannot carry out the request.
    ErrAgentRefused ErrorCode = "KILN-E0905"

    // ErrFilesNotCopied: files could not be read or written on the host.
    ErrFilesNotCopied ErrorCode = "KILN-E0906"

    // ErrGuestPanicked: the guest kernel panicked.
    ErrGuestPanicked ErrorCode = "KILN-E0907"

    // ErrDeviceNotReleased: the guest has not released a device in time.
    ErrDeviceNotReleased ErrorCode = "KILN-E0908"

    // ErrAgentTooOld: the guest agent is too old for the request.
    ErrAgentTooOld ErrorCode = "KILN-E0909"

    // ErrGuestDataTooLarge: the guest sent more data than permitted. The limits are
    // [WithMaxCopySize] and [Cmd.MaxOutput].
    ErrGuestDataTooLarge ErrorCode = "KILN-E0910"

    // ErrProgramNotStarted: the program of a container image could not start, or its
    // guest failed.
    ErrProgramNotStarted ErrorCode = "KILN-E0911"

    // ErrAddressNotUsable: Kiln cannot listen on an address.
    ErrAddressNotUsable ErrorCode = "KILN-E1001"

    // ErrCertificateNotUsable: a certificate or key cannot be used.
    ErrCertificateNotUsable ErrorCode = "KILN-E1002"

    // ErrHostNotReached: the host of a remote VM cannot be reached, or the TLS
    // handshake failed.
    ErrHostNotReached ErrorCode = "KILN-E1003"

    // ErrNotPossibleRemotely: the operation works only on the host of the VM.
    ErrNotPossibleRemotely ErrorCode = "KILN-E1004"

    // ErrAccessDenied: the server of a remote VM refused the access token or the
    // certificate of the client.
    ErrAccessDenied ErrorCode = "KILN-E1005"

    // ErrContainerImageNotFound: the store has no such container image.
    ErrContainerImageNotFound ErrorCode = "KILN-E1101"

    // ErrContainerImageNotUsable: a container image is invalid, or Kiln does not
    // support it.
    ErrContainerImageNotUsable ErrorCode = "KILN-E1102"

    // ErrImageStoreNotUsable: the store for container images cannot be read or
    // written.
    ErrImageStoreNotUsable ErrorCode = "KILN-E1103"

    // ErrContainerImageInUse: a VM uses the disk of a container image.
    ErrContainerImageInUse ErrorCode = "KILN-E1104"

    // ErrBootFilesNotFound: the kernel or the guest agent for VMs from container
    // images is not installed.
    ErrBootFilesNotFound ErrorCode = "KILN-E1105"

    // ErrContainerImagePlatform: the container image is for another architecture.
    ErrContainerImagePlatform ErrorCode = "KILN-E1106"

    // ErrRegistryContentWrong: a registry has sent content with a wrong digest.
    ErrRegistryContentWrong ErrorCode = "KILN-E1107"

    // ErrRegistryAccessDenied: a registry denies access to the container image.
    ErrRegistryAccessDenied ErrorCode = "KILN-E1108"

    // ErrRegistryRateLimit: a registry accepts no more requests for now.
    ErrRegistryRateLimit ErrorCode = "KILN-E1109"

    // ErrRegistryNotReachable: there is no connection to a registry.
    ErrRegistryNotReachable ErrorCode = "KILN-E1110"

    // ErrRegistryResponse: a registry has sent an unexpected response.
    ErrRegistryResponse ErrorCode = "KILN-E1111"

    // ErrInternal: a bug in Kiln.
    ErrInternal ErrorCode = "KILN-E9901"
)
```

<a name="kiln.ErrorCode.Error"></a>
#### func (ErrorCode) Error

```go
func (c ErrorCode) Error() string
```

Error returns the code.

<a name="kiln.Event"></a>
### type Event

Event is an event of a VM.

```go
type Event struct {
    // ID is the number of the event. Numbers are ascending.
    ID  uint64 `json:"id"`

    // Time is the time of the event.
    Time time.Time `json:"time"`

    // Type is the type of the event.
    Type EventType `json:"type"`

    // Stop is the reason for the stop, for EventStopped.
    Stop *Stop `json:"stop,omitempty"`

    // Size is the memory size of the guest for EventMemoryResized. For
    // EventSnapshotProgress, it is the total size of the memory and the disks. The
    // files can be smaller, because ranges of zeros are holes.
    Size ByteSize `json:"size,omitempty"`

    // Count is the number of vCPUs, for EventVCPUsResized.
    Count int `json:"count,omitempty"`

    // Written is the processed part of Size, for EventSnapshotProgress. When both
    // are equal, a part of the data may still have to be synchronized to the disk
    // of the host.
    Written ByteSize `json:"written,omitempty"`

    // Snapshot is the ID of the snapshot, for EventSnapshotProgress.
    Snapshot string `json:"snapshot,omitempty"`

    // Disk is the ID of the disk, for EventDiskAdded and EventDiskRemoved.
    Disk string `json:"disk,omitempty"`

    // Network is the ID of the network card, for EventNetworkAdded and
    // EventNetworkRemoved.
    Network string `json:"network,omitempty"`

    // Share is the tag of the shared directory, for EventShareAdded and
    // EventShareRemoved.
    Share string `json:"share,omitempty"`

    // VhostUser is the ID of the vhost-user device, for EventVhostUserAdded and
    // EventVhostUserRemoved.
    VhostUser string `json:"vhost_user,omitempty"`

    // Pmem is the ID of the pmem device, for EventPmemAdded and EventPmemRemoved.
    Pmem string `json:"pmem,omitempty"`

    // HostDevice is the ID of the PCI device of the host, for EventHostDeviceAdded
    // and EventHostDeviceRemoved.
    HostDevice string `json:"host_device,omitempty"`
}
```

<a name="kiln.EventType"></a>
### type EventType

EventType is the type of an event of a VM.

```go
type EventType string
```

<a name="kiln.EventCreated"></a><a name="kiln.EventStarted"></a><a name="kiln.EventPaused"></a><a name="kiln.EventResumed"></a><a name="kiln.EventMemoryRestored"></a><a name="kiln.EventMemoryResized"></a><a name="kiln.EventVCPUsResized"></a><a name="kiln.EventDiskAdded"></a><a name="kiln.EventDiskRemoved"></a><a name="kiln.EventNetworkAdded"></a><a name="kiln.EventNetworkRemoved"></a><a name="kiln.EventShareAdded"></a><a name="kiln.EventShareRemoved"></a><a name="kiln.EventVhostUserAdded"></a><a name="kiln.EventVhostUserRemoved"></a><a name="kiln.EventPmemAdded"></a><a name="kiln.EventPmemRemoved"></a><a name="kiln.EventHostDeviceAdded"></a><a name="kiln.EventHostDeviceRemoved"></a><a name="kiln.EventSnapshotProgress"></a><a name="kiln.EventShutdownRequested"></a><a name="kiln.EventPanicked"></a><a name="kiln.EventRebooted"></a><a name="kiln.EventDeadlinePassed"></a><a name="kiln.EventStopped"></a><a name="kiln.EventMissed"></a>

The types of events. Newer versions of Kiln may have others.

```go
const (
    // EventCreated: the VM was created.
    EventCreated EventType = "created"

    // EventStarted: the VM was started.
    EventStarted EventType = "started"

    // EventPaused: the VM was paused.
    EventPaused EventType = "paused"

    // EventResumed: the VM was resumed after a pause.
    EventResumed EventType = "resumed"

    // EventMemoryRestored: all memory that was missing at the restore has been
    // loaded. The VM no longer needs the memory server or the memory in the
    // snapshots.
    EventMemoryRestored EventType = "memory-restored"

    // EventMemoryResized: the guest has reached the requested memory size, which
    // is in [Event.Size]. There is one event for each request, unless another
    // request has replaced it, and one after each reboot in which the guest lost
    // hotplugged memory and has it again.
    EventMemoryResized EventType = "memory-resized"

    // EventVCPUsResized: the guest has the requested number of vCPUs, which is in
    // [Event.Count]. There is one event for each request, unless another request
    // has replaced it.
    EventVCPUsResized EventType = "vcpus-resized"

    // EventDiskAdded: a disk was added. [Event.Disk] contains its ID.
    EventDiskAdded EventType = "disk-added"

    // EventDiskRemoved: the guest has released a disk, and its files are closed.
    // [Event.Disk] contains its ID.
    EventDiskRemoved EventType = "disk-removed"

    // EventNetworkAdded: a network card was added. [Event.Network] contains its ID.
    EventNetworkAdded EventType = "network-added"

    // EventNetworkRemoved: the guest has released a network card. [Event.Network]
    // contains its ID.
    EventNetworkRemoved EventType = "network-removed"

    // EventShareAdded: a shared directory was added. [Event.Share] contains its tag.
    EventShareAdded EventType = "share-added"

    // EventShareRemoved: the guest has released a shared directory. [Event.Share]
    // contains its tag.
    EventShareRemoved EventType = "share-removed"

    // EventVhostUserAdded: a vhost-user device was added. [Event.VhostUser] contains
    // its ID.
    EventVhostUserAdded EventType = "vhost-user-added"

    // EventVhostUserRemoved: the guest has released a vhost-user device, and Kiln has
    // closed the connection to its back end. [Event.VhostUser] contains the ID of the
    // device.
    EventVhostUserRemoved EventType = "vhost-user-removed"

    // EventPmemAdded: a pmem device was added. [Event.Pmem] contains its ID.
    EventPmemAdded EventType = "pmem-added"

    // EventPmemRemoved: the guest has released a pmem device. Its image is unlocked
    // as soon as no other device of the VM uses it. [Event.Pmem] contains the ID of
    // the device.
    EventPmemRemoved EventType = "pmem-removed"

    // EventHostDeviceAdded: a PCI device of the host was added. [Event.HostDevice]
    // contains its ID.
    EventHostDeviceAdded EventType = "host-device-added"

    // EventHostDeviceRemoved: the guest has released a PCI device of the host, and
    // the host can use it again. [Event.HostDevice] contains its ID.
    EventHostDeviceRemoved EventType = "host-device-removed"

    // EventSnapshotProgress: a part of a snapshot was written. [Event.Snapshot],
    // [Event.Written] and [Event.Size] describe the progress. There are at most
    // ten events for each snapshot, and none for a snapshot that takes less than
    // 100 ms.
    EventSnapshotProgress EventType = "snapshot-progress"

    // EventShutdownRequested: a shutdown of the guest was requested.
    EventShutdownRequested EventType = "shutdown-requested"

    // EventPanicked: the guest kernel panicked. The VM continues, unless
    // [Lifecycle.OnPanic] is [OnPanicStop].
    EventPanicked EventType = "panicked"

    // EventRebooted: the guest rebooted, and the VM continues.
    EventRebooted EventType = "rebooted"

    // EventDeadlinePassed: the deadline of the VM passed. A VM that was running is
    // now paused or stopped, which the next event reports.
    EventDeadlinePassed EventType = "deadline-passed"

    // EventStopped: the VM has stopped. [Event.Stop] contains the reason.
    EventStopped EventType = "stopped"

    // EventMissed: earlier events are no longer stored and were skipped.
    EventMissed EventType = "missed"
)
```

<a name="kiln.ExitError"></a>
### type ExitError

ExitError is the result of an unsuccessful command.

```go
type ExitError struct {
    // Code is the exit code, if the command exited.
    Code int

    // Signal is the number in Linux of the signal that killed the command, or
    // zero.
    Signal int

    // Stderr is the beginning of the standard error, if the command was run by
    // [Cmd.Output] without a [Cmd.Stderr].
    Stderr []byte
}
```

<a name="kiln.ExitError.Error"></a>
#### func (\*ExitError) Error

```go
func (e *ExitError) Error() string
```

Error describes the result.

<a name="kiln.ExitError.ExitCode"></a>
#### func (\*ExitError) ExitCode

```go
func (e *ExitError) ExitCode() int
```

ExitCode returns the exit code that a shell would report: that of the command, or 128 plus the number of the signal.

<a name="kiln.Feature"></a>
### type Feature

Feature is the name of a feature that depends on the version of Kiln or on the host. The meaning of a name never changes.

```go
type Feature string
```

<a name="kiln.FeatureDisk"></a><a name="kiln.FeatureDiskOverlay"></a><a name="kiln.FeatureTemporaryDiskOverlay"></a><a name="kiln.FeatureDiskSize"></a><a name="kiln.FeatureDiskResize"></a><a name="kiln.FeatureDiskDiscard"></a><a name="kiln.FeatureDiskQueues"></a><a name="kiln.FeatureDiskDirectIO"></a><a name="kiln.FeatureDiskServer"></a><a name="kiln.FeatureTapNetwork"></a><a name="kiln.FeatureAutomaticNetwork"></a><a name="kiln.FeaturePassedNetwork"></a><a name="kiln.FeatureUserNetwork"></a><a name="kiln.FeatureNetworkQueues"></a><a name="kiln.FeatureNetworkVhost"></a><a name="kiln.FeatureNetworkReach"></a><a name="kiln.FeatureNetworkReachNames"></a><a name="kiln.FeatureSharedDirectory"></a><a name="kiln.FeatureShareExtendedAttributes"></a><a name="kiln.FeatureShareHotplug"></a><a name="kiln.FeatureVhostUser"></a><a name="kiln.FeatureVhostUserHotplug"></a><a name="kiln.FeatureHostDevice"></a><a name="kiln.FeaturePmem"></a><a name="kiln.FeaturePmemHotplug"></a><a name="kiln.FeatureMetadata"></a><a name="kiln.FeatureVsock"></a><a name="kiln.FeatureVsockAPI"></a><a name="kiln.FeaturePause"></a><a name="kiln.FeatureShutdown"></a><a name="kiln.FeatureConsole"></a><a name="kiln.FeatureEvents"></a><a name="kiln.FeatureMetrics"></a><a name="kiln.FeatureSerialFIFO"></a><a name="kiln.FeatureSerialKeep"></a><a name="kiln.FeatureCPUProfile"></a><a name="kiln.FeatureNestedVirtualization"></a><a name="kiln.FeatureHyperV"></a><a name="kiln.FeatureCPUHotplug"></a><a name="kiln.FeatureBalloon"></a><a name="kiln.FeatureBalloonReclaim"></a><a name="kiln.FeatureMemoryGrowth"></a><a name="kiln.FeatureHugePages"></a><a name="kiln.FeatureRateLimits"></a><a name="kiln.FeatureRateLimitChanges"></a><a name="kiln.FeatureHotplug"></a><a name="kiln.FeatureOnStop"></a><a name="kiln.FeatureDeadline"></a><a name="kiln.FeatureRestart"></a><a name="kiln.FeatureSnapshot"></a><a name="kiln.FeatureIncrementalSnapshot"></a><a name="kiln.FeatureSnapshotDisks"></a><a name="kiln.FeatureSnapshotDiskServer"></a><a name="kiln.FeatureSnapshotStream"></a><a name="kiln.FeaturePanicSnapshot"></a><a name="kiln.FeatureDump"></a><a name="kiln.FeatureDebugger"></a><a name="kiln.FeatureWorkingSet"></a><a name="kiln.FeatureMemoryServer"></a><a name="kiln.FeatureFork"></a><a name="kiln.FeaturePathConfinement"></a><a name="kiln.FeatureJail"></a>

The features that this version of the package knows. docs/INTERFACE.md in the repository of Kiln describes their requirements.

```go
const (
    FeatureDisk                    Feature = "disk"
    FeatureDiskOverlay             Feature = "disk.overlay"
    FeatureTemporaryDiskOverlay    Feature = "disk.temporary-overlay"
    FeatureDiskSize                Feature = "disk.size"
    FeatureDiskResize              Feature = "disk.resize"
    FeatureDiskDiscard             Feature = "disk.discard"
    FeatureDiskQueues              Feature = "disk.queues"
    FeatureDiskDirectIO            Feature = "disk.direct-io"
    FeatureDiskServer              Feature = "disk.server"
    FeatureTapNetwork              Feature = "network.tap"
    FeatureAutomaticNetwork        Feature = "network.automatic"
    FeaturePassedNetwork           Feature = "network.passed"
    FeatureUserNetwork             Feature = "network.user"
    FeatureNetworkQueues           Feature = "network.queues"
    FeatureNetworkVhost            Feature = "network.vhost"
    FeatureNetworkReach            Feature = "network.reach"
    FeatureNetworkReachNames       Feature = "network.reach-names"
    FeatureSharedDirectory         Feature = "share"
    FeatureShareExtendedAttributes Feature = "share.extended-attributes"
    FeatureShareHotplug            Feature = "share.hotplug"
    FeatureVhostUser               Feature = "vhost-user"
    FeatureVhostUserHotplug        Feature = "vhost-user.hotplug"
    FeatureHostDevice              Feature = "host-device"
    FeaturePmem                    Feature = "pmem"
    FeaturePmemHotplug             Feature = "pmem.hotplug"
    FeatureMetadata                Feature = "metadata"
    FeatureVsock                   Feature = "vsock"
    FeatureVsockAPI                Feature = "vsock.api"
    FeaturePause                   Feature = "pause"
    FeatureShutdown                Feature = "shutdown"
    FeatureConsole                 Feature = "console"
    FeatureEvents                  Feature = "events"
    FeatureMetrics                 Feature = "metrics"
    FeatureSerialFIFO              Feature = "serial.fifo"
    FeatureSerialKeep              Feature = "serial.keep"
    FeatureCPUProfile              Feature = "cpu.profile"
    FeatureNestedVirtualization    Feature = "cpu.nested-virtualization"
    FeatureHyperV                  Feature = "cpu.hyper-v"
    FeatureCPUHotplug              Feature = "cpu.hotplug"
    FeatureBalloon                 Feature = "balloon"
    FeatureBalloonReclaim          Feature = "balloon.reclaim"
    FeatureMemoryGrowth            Feature = "memory.growth"
    FeatureHugePages               Feature = "memory.huge-pages"
    FeatureRateLimits              Feature = "rate-limits"
    FeatureRateLimitChanges        Feature = "rate-limits.change"
    FeatureHotplug                 Feature = "hotplug"
    FeatureOnStop                  Feature = "on-stop"
    FeatureDeadline                Feature = "deadline"
    FeatureRestart                 Feature = "restart"
    FeatureSnapshot                Feature = "snapshot"
    FeatureIncrementalSnapshot     Feature = "snapshot.incremental"
    FeatureSnapshotDisks           Feature = "snapshot.disks"
    FeatureSnapshotDiskServer      Feature = "snapshot.disk-server"
    FeatureSnapshotStream          Feature = "snapshot.stream"
    FeaturePanicSnapshot           Feature = "snapshot.panic"
    FeatureDump                    Feature = "dump"
    FeatureDebugger                Feature = "debugger"
    FeatureWorkingSet              Feature = "snapshot.working-set"
    FeatureMemoryServer            Feature = "snapshot.memory-server"
    FeatureFork                    Feature = "fork"
    FeaturePathConfinement         Feature = "confinement.paths"
    FeatureJail                    Feature = "jail"
)
```

<a name="kiln.ForkOption"></a>
### type ForkOption

ForkOption is an option of [Client.Fork](#kiln.Client.Fork).

```go
type ForkOption interface {
    // contains filtered or unexported methods
}
```

<a name="kiln.WithNewOverlays"></a>
#### func WithNewOverlays

```go
func WithNewOverlays(overlays map[string]NewOverlay) ForkOption
```

WithNewOverlays specifies the new overlays of the parent, by disk ID. The previous overlay becomes a layer that the parent and all children read. The default for a missing disk is the same as in [Child.Disks](#kiln.Child).

<a name="kiln.ForkedChild"></a>
### type ForkedChild

ForkedChild is a child of a VM.

```go
type ForkedChild struct {
    // Client sends requests to the child's process. They wait until the VM exists.
    *Client

    // Name is the name of the child.
    Name string

    // Process is the process of the child.
    Process HostProcess

    // Err is set if the host could not create the process of the child. The child
    // then does not exist.
    Err error
}
```

<a name="kiln.Forks"></a>
### type Forks

Forks is the result of [Client.Fork](#kiln.Client.Fork).

```go
type Forks struct {
    // VM is the current state of the parent. Its disks have new overlays if the
    // guest had written data.
    VM  VM

    // Children contains the children in the order of the request.
    Children []ForkedChild
}
```

<a name="kiln.GuestConn"></a>
### type GuestConn

GuestConn is a connection to a TCP server in a guest, from [Agent.Dial](#kiln.Agent.Dial).

[GuestConn.CloseWrite](#kiln.GuestConn.CloseWrite) ends the data for the server, which can still respond. [GuestConn.Close](#kiln.GuestConn.Close) ends it as well. If the connection breaks before that, the server gets an error instead of the end of the data. Likewise, a read returns [io.EOF](https://pkg.go.dev/io#EOF) only if the server has sent all its data. If the server has reset the connection, the error matches [syscall.ECONNRESET](https://pkg.go.dev/syscall#ECONNRESET).

```go
type GuestConn struct {
    // contains filtered or unexported fields
}
```

<a name="kiln.GuestConn.Close"></a>
#### func (\*GuestConn) Close

```go
func (c *GuestConn) Close() error
```

Close closes the connection. It waits up to ten seconds if the server is slow to accept the data. If another goroutine is writing, the server gets an error instead of the end of the data.

<a name="kiln.GuestConn.CloseWrite"></a>
#### func (\*GuestConn) CloseWrite

```go
func (c *GuestConn) CloseWrite() error
```

CloseWrite ends the data for the server, which can still respond.

<a name="kiln.GuestConn.LocalAddr"></a>
#### func (\*GuestConn) LocalAddr

```go
func (c *GuestConn) LocalAddr() net.Addr
```

LocalAddr returns the address of the connection to Kiln.

<a name="kiln.GuestConn.Read"></a>
#### func (\*GuestConn) Read

```go
func (c *GuestConn) Read(buffer []byte) (int, error)
```

Read reads data of the server.

<a name="kiln.GuestConn.RemoteAddr"></a>
#### func (\*GuestConn) RemoteAddr

```go
func (c *GuestConn) RemoteAddr() net.Addr
```

RemoteAddr returns the address of the server in the guest.

<a name="kiln.GuestConn.SetDeadline"></a>
#### func (\*GuestConn) SetDeadline

```go
func (c *GuestConn) SetDeadline(deadline time.Time) error
```

SetDeadline sets the deadline of reads and writes.

<a name="kiln.GuestConn.SetReadDeadline"></a>
#### func (\*GuestConn) SetReadDeadline

```go
func (c *GuestConn) SetReadDeadline(deadline time.Time) error
```

SetReadDeadline sets the deadline of reads. No data is lost if a read exceeds it.

<a name="kiln.GuestConn.SetWriteDeadline"></a>
#### func (\*GuestConn) SetWriteDeadline

```go
func (c *GuestConn) SetWriteDeadline(deadline time.Time) error
```

SetWriteDeadline sets the deadline of writes. After a write exceeded it, a connection to a VM on another host accepts no further data.

<a name="kiln.GuestConn.Write"></a>
#### func (\*GuestConn) Write

```go
func (c *GuestConn) Write(bytes []byte) (int, error)
```

Write writes data for the server.

<a name="kiln.GuestMemoryUse"></a>
### type GuestMemoryUse

GuestMemoryUse contains the memory statistics that a guest reports. They are not trustworthy. Missing statistics are nil.

```go
type GuestMemoryUse struct {
    // Total is the total memory, without the memory that the kernel reserved
    // during boot. Linux includes the balloon if DeflateOnOOM is enabled, and
    // excludes it otherwise.
    Total *ByteSize `json:"total,omitempty"`

    // Free is the amount of unused memory.
    Free *ByteSize `json:"free,omitempty"`

    // Available is the amount of memory that programs can allocate without
    // swapping.
    Available *ByteSize `json:"available,omitempty"`

    // FileCaches is the size of the page cache.
    FileCaches *ByteSize `json:"file_caches,omitempty"`

    // SwappedIn is the amount of data read from swap space since boot.
    SwappedIn *ByteSize `json:"swapped_in,omitempty"`

    // SwappedOut is the amount of data written to swap space since boot.
    SwappedOut *ByteSize `json:"swapped_out,omitempty"`

    // MajorFaults is the number of page faults since boot that required disk I/O.
    MajorFaults *uint64 `json:"major_faults,omitempty"`

    // MinorFaults is the number of all other page faults since boot.
    MinorFaults *uint64 `json:"minor_faults,omitempty"`

    // OutOfMemoryKills is the number of processes that the kernel has killed since
    // boot because of low memory.
    OutOfMemoryKills *uint64 `json:"out_of_memory_kills,omitempty"`
}
```

<a name="kiln.HostDevice"></a>
### type HostDevice

HostDevice is a PCI device of the host that the guest uses with its own driver, such as an NVMe disk, a network card or a virtual function of one. The device must be bound to vfio-pci, and belongs to the VM as long as the VM exists.

```go
type HostDevice struct {
    // ID is the ID of the device. The default for the first device is "host0".
    ID  string `json:"id,omitempty"`

    // Address is the PCI address on the host, such as "0000:01:00.0". The command
    // "lspci -D" lists the addresses.
    Address string `json:"address"`
}
```

<a name="kiln.HostProcess"></a>
### type HostProcess

HostProcess is a process on the host.

```go
type HostProcess struct {
    // ID is the process ID.
    ID int `json:"id"`
}
```

<a name="kiln.HugePages"></a>
### type HugePages

HugePages are the pages of the host that contain guest memory.

```go
type HugePages string
```

<a name="kiln.HugePagesTransparent"></a><a name="kiln.HugePagesOff"></a><a name="kiln.HugePagesReserved2MiB"></a><a name="kiln.HugePagesReserved1GiB"></a>

The kinds of pages.

```go
const (
    // HugePagesTransparent: huge pages of 2 MiB if the host has free ones, and
    // otherwise pages of 4 KiB.
    HugePagesTransparent HugePages = "transparent"
    // HugePagesOff: pages of 4 KiB. An idle guest needs less memory of the host,
    // but every guest is slower.
    HugePagesOff HugePages = "off"
    // HugePagesReserved2MiB: pages of 2 MiB that the administrator has reserved. The host
    // sets all memory of the VM aside until the VM is removed.
    HugePagesReserved2MiB HugePages = "reserved-2MiB"
    // HugePagesReserved1GiB: like HugePagesReserved2MiB, with pages of 1 GiB.
    HugePagesReserved1GiB HugePages = "reserved-1GiB"
)
```

<a name="kiln.IO"></a>
### type IO

IO contains the I/O settings of a VM.

```go
type IO struct {
    // Workers is the number of threads that serve the device queues. The default
    // is one.
    Workers int `json:"workers,omitempty"`
}
```

<a name="kiln.Jail"></a>
### type Jail

Jail isolates the process of a VM, so that a guest that escapes from its VM cannot access the host.

The process sees only the files in the root directory, and runs as an unprivileged user. All paths in its requests, such as those in a [Spec](#kiln.Spec), are relative to the jail. The caller must place the files of the VM there, before or after the start of the process, and make writable files belong to the user. The files are not removed with the VM.

```go
type Jail struct {
    // Root is the directory that becomes the root of the file system.
    Root string

    // User is the user ID of the process. Group is its group ID, by default the
    // same number. Each VM should have its own user, because processes of the same
    // user can access each other.
    User, Group int

    // Socket is the path of the API socket in the jail. The default is
    // /run/api.sock.
    Socket string

    // NetworkNamespace is the network namespace to join, such as /run/netns/web.
    // The default is a new, empty one.
    NetworkNamespace string

    // ControlGroup is the control group (version 2) to join, such as kiln/web. It
    // is created if it does not exist.
    ControlGroup string

    // ControlGroupLimits contains the limits of the control group by file name,
    // such as "memory.max": "1G".
    ControlGroupLimits map[string]string

    // OpenFiles is the maximum number of open files of the process. Zero means the
    // default of Kiln.
    OpenFiles int

    // FileSize is the maximum size of files that the process writes. Zero means no
    // limit.
    FileSize ByteSize
}
```

<a name="kiln.Jail.Path"></a>
#### func (Jail) Path

```go
func (j Jail) Path(path string) string
```

Path converts a path in the jail to a path on the host.

Do not follow links in the jail after the VM has run. A guest that escaped from its VM can have created links to locations outside the jail.

<a name="kiln.LayerCounts"></a>
### type LayerCounts

LayerCounts has the numbers of the layers of a disk at the start of a merge.

```go
type LayerCounts struct {
    // Listed is the number of layers in the spec of the disk. They are below the
    // merged layer.
    Listed int `json:"listed"`
    // Unlisted is the number of layers in the file.
    Unlisted int `json:"unlisted"`
}
```

<a name="kiln.LayerServer"></a>
### type LayerServer

LayerServer describes a disk server that provides the files of layers on demand. The VM connects to it once for each layer.

```go
type LayerServer struct {
    // Socket is the path of the Unix socket of the server.
    Socket string `json:"socket"`

    // TimeoutMS is the time that a read of the guest waits for the server, in
    // milliseconds. The same limit applies to the first connection for each layer.
    // The default is one minute.
    TimeoutMS int64 `json:"timeout_ms,omitempty"`

    // OnTimeout is the action if a read exceeds the timeout.
    OnTimeout OnDiskTimeout `json:"on_timeout,omitempty"`
}
```

<a name="kiln.Lifecycle"></a>
### type Lifecycle

Lifecycle contains the actions for a stop, a reboot, a panic and a shutdown of a VM.

```go
type Lifecycle struct {
    // OnStop is the action of the process when the VM has stopped.
    OnStop OnStop `json:"on_stop,omitempty"`

    // OnReboot is the action when the guest reboots.
    OnReboot OnReboot `json:"on_reboot,omitempty"`

    // OnPanic is the action when the guest kernel panics. Kiln learns of it if the
    // kernel has a driver for the pvpanic device.
    OnPanic OnPanic `json:"on_panic,omitempty"`

    // PanicDump is the file for a crash dump when the guest kernel panics: an ELF
    // core file for debuggers such as crash and drgn. Kiln creates the file with
    // the VM. It stays empty until the first panic, and always contains the dump
    // of the last one. The dump contains all secrets in the memory of the guest.
    PanicDump string `json:"panic_dump,omitempty"`

    // PanicSnapshot is the directory for a snapshot of the VM when the guest kernel
    // panics. Kiln creates the files with the VM. They stay empty until the first
    // panic, and later panics do not replace the snapshot. It contains the memory
    // and all disks with an overlay, and can be restored like any other. It cannot
    // be combined with PanicDump.
    PanicSnapshot string `json:"panic_snapshot,omitempty"`

    // Forkable allows forks of the running VM. The process then has access to more
    // system calls of the host, as has a guest that escapes from its VM.
    Forkable bool `json:"forkable,omitempty"`

    // Hotplug allows adding devices, such as disks and network cards, to the
    // running VM, and removing them. The guest then has 31 hotplug slots, and the process has
    // access to more system calls, as with Forkable.
    Hotplug bool `json:"hotplug,omitempty"`

    // ShutdownTimeoutMS is the time limit for a graceful shutdown, in
    // milliseconds, after which the VM is killed. It applies when the process
    // receives a signal such as SIGTERM. The default is 10 s.
    ShutdownTimeoutMS int64 `json:"shutdown_timeout_ms,omitempty"`

    // Deadline is the time at which Kiln pauses or kills the VM, unless a client
    // extends it before with [Client.Update]. It also takes effect if no client is
    // left.
    Deadline *Deadline `json:"deadline,omitempty"`
}
```

<a name="kiln.LifecycleOverrides"></a>
### type LifecycleOverrides

LifecycleOverrides contains the lifecycle settings of a restored VM.

```go
type LifecycleOverrides struct {
    // OnStop is the action of the process when the VM has stopped. The default is
    // OnStopStay, regardless of the saved VM.
    OnStop OnStop `json:"on_stop,omitempty"`

    // OnReboot is the action when the guest reboots.
    OnReboot OnReboot `json:"on_reboot,omitempty"`

    // OnPanic is the action when the guest kernel panics.
    OnPanic OnPanic `json:"on_panic,omitempty"`

    // PanicDump is the file for a crash dump when the guest kernel panics.
    PanicDump string `json:"panic_dump,omitempty"`

    // PanicSnapshot is the directory for a snapshot of the VM when the guest kernel
    // panics.
    PanicSnapshot string `json:"panic_snapshot,omitempty"`

    // Forkable allows forks of the running VM.
    Forkable *bool `json:"forkable,omitempty"`

    // ShutdownTimeoutMS is the time limit for a graceful shutdown, in
    // milliseconds, after which the VM is killed. It applies when the process
    // receives a signal such as SIGTERM. The default is 10 s.
    ShutdownTimeoutMS int64 `json:"shutdown_timeout_ms,omitempty"`

    // Deadline is the deadline, which counts from the creation of the new VM. By
    // default, it is as long as that of the saved VM. A deadline without any field
    // removes it.
    Deadline *Deadline `json:"deadline,omitempty"`
}
```

<a name="kiln.LifecycleUpdate"></a>
### type LifecycleUpdate

LifecycleUpdate contains the new reactions to lifecycle events.

```go
type LifecycleUpdate struct {
    // Deadline is the new deadline, which counts from now. A deadline without any
    // field removes it. The VM can be in any state. A VM that was paused at its
    // deadline stays paused until a client resumes it.
    Deadline *Deadline `json:"deadline,omitempty"`
}
```

<a name="kiln.Memory"></a>
### type Memory

Memory contains the memory settings of a VM.

```go
type Memory struct {
    // Size is the memory size at boot, a multiple of 4 KiB. The default is 512
    // MiB. If Max is larger, [Client.Update] can change the size of a running VM,
    // but not below Size.
    Size ByteSize `json:"size,omitempty"`

    // Max is the maximum memory size of the running VM. By default, the size
    // cannot change. The difference to Size must be a multiple of [Memory.Step].
    // The guest requires a virtio-mem driver.
    Max ByteSize `json:"max,omitempty"`

    // TrackChanges enables dirty page tracking after the first snapshot or a
    // restore, as required for incremental snapshots. It slows down the guest.
    // The back ends of vhost-user devices must be able to log their writes.
    TrackChanges bool `json:"track_changes,omitempty"`

    // HugePages selects the pages of the host that contain the memory. The default
    // is [HugePagesTransparent].
    HugePages HugePages `json:"huge_pages,omitempty"`

    // Prefault makes the host allocate all memory before the guest starts. By
    // default, the host allocates each page at the first use. A restore then reads
    // all memory before the guest runs.
    Prefault bool `json:"prefault,omitempty"`

    // Shared makes the memory available to other processes, so that
    // [Client.AddVhostUser] can add devices to the running VM. The memory of a VM
    // with [Spec.VhostUser] is always shared. Shared memory has no transparent huge
    // pages, and a restore reads all of it before the guest runs.
    Shared bool `json:"shared,omitempty"`
}
```

<a name="kiln.Memory.Step"></a>
#### func (Memory) Step

```go
func (m Memory) Step() ByteSize
```

Step returns the granularity of changes of the memory size of a running VM. It is 2 MiB for a Max of up to 1 GiB, and larger above that, for example 8 MiB for 4 GiB. It depends only on Max.

<a name="kiln.MemoryOverrides"></a>
### type MemoryOverrides

MemoryOverrides contains the memory settings of a restored VM.

```go
type MemoryOverrides struct {
    // TrackChanges enables dirty page tracking, which allows snapshots that are
    // incremental to the restored one.
    TrackChanges *bool `json:"track_changes,omitempty"`

    // HugePages selects the pages of the host that contain the memory.
    HugePages HugePages `json:"huge_pages,omitempty"`

    // Prefault makes the host allocate all memory before the guest runs.
    Prefault *bool `json:"prefault,omitempty"`

    // Shared makes the memory available to other processes, so that
    // [Client.AddVhostUser] can add devices to the running VM.
    Shared *bool `json:"shared,omitempty"`
}
```

<a name="kiln.MemoryRange"></a>
### type MemoryRange

MemoryRange is a range of guest memory.

```go
type MemoryRange struct {
    // Offset is the start of the range in bytes, relative to the start of the
    // file "memory" in a snapshot.
    Offset int64

    // Size is the size of the range in bytes.
    Size int64
}
```

<a name="kiln.SnapshotMemory"></a>
#### func SnapshotMemory

```go
func SnapshotMemory(directory string) ([]MemoryRange, error)
```

SnapshotMemory returns the ranges of guest memory that the snapshot in a directory contains, in ascending order. A full snapshot contains all memory. An incremental one contains only the changes since its parent.

Programs that store snapshots elsewhere can use SnapshotMemory to transfer only the changes. The holes in the file "memory" are not sufficient for this, because a hole can also be memory that was overwritten with zeros.

<a name="kiln.MemoryState"></a>
### type MemoryState

MemoryState is the state of the memory restore of a VM.

```go
type MemoryState string
```

<a name="kiln.MemoryResident"></a><a name="kiln.MemoryMapped"></a><a name="kiln.MemoryRestoring"></a>

The states of the memory restore.

```go
const (
    // MemoryResident: all memory is loaded. The VM does not depend on a snapshot.
    MemoryResident MemoryState = "resident"

    // MemoryMapped: all memory is available, but the pages that the guest has not
    // written are mapped from the files of the snapshot, which must stay
    // unchanged.
    MemoryMapped MemoryState = "mapped"

    // MemoryRestoring: a part of the memory has not been loaded yet from the files
    // of the snapshot or the memory server.
    MemoryRestoring MemoryState = "restoring"
)
```

<a name="kiln.MemoryUpdate"></a>
### type MemoryUpdate

MemoryUpdate contains the new settings of the memory of a VM.

```go
type MemoryUpdate struct {
    // Size is the requested memory size, from the boot size up to [Memory.Max].
    // The guest changes its size asynchronously, and keeps memory that it cannot
    // free. [VMMemory.Size] is the current size.
    Size *ByteSize `json:"size,omitempty"`
}
```

<a name="kiln.MigrationOption"></a>
### type MigrationOption

MigrationOption is an option of [Client.Migrate](#kiln.Client.Migrate).

```go
type MigrationOption interface {
    // contains filtered or unexported methods
}
```

<a name="kiln.WithCopiedOverlays"></a>
#### func WithCopiedOverlays

```go
func WithCopiedOverlays(disks ...string) MigrationOption
```

WithCopiedOverlays copies the persistent overlays of the disks with these IDs. The destination creates the files, which must not exist there, and needs only the image and the layers of each disk. The files at the source remain, and are outdated. Both hosts need a later version than Kiln 1.0.

<a name="kiln.WithMaxPause"></a>
#### func WithMaxPause

```go
func WithMaxPause(pause time.Duration) MigrationOption
```

WithMaxPause specifies the maximum pause of the guest for the memory and the copied overlays that remain at the end of a migration. If Kiln expects a longer pause, the migration fails. The default is 300 ms.

<a name="kiln.Network"></a>
### type Network

Network is a network card of a VM.

```go
type Network struct {
    // ID is the ID of the network card. The default for the first card is "net0".
    ID  string `json:"id,omitempty"`

    // Backend is the kind of network.
    Backend NetworkBackend `json:"backend,omitempty"`

    // Tap is the name of the tap device, for NetworkTap.
    Tap string `json:"tap,omitempty"`

    // MAC is the MAC address of the card. The default is a generated address.
    MAC string `json:"mac,omitempty"`

    // Queues is the number of queue pairs, each with a queue for either direction.
    // The default is one. With several pairs, the vCPUs of the guest send and
    // receive in parallel, and the threads of IO.Workers serve them. A device of
    // NetworkTap must then have the flag multi_queue. NetworkUser supports only one
    // pair. All pairs share the rate limits.
    Queues int `json:"queues,omitempty"`

    // Vhost has the host kernel serve the queues, with vhost-net. Round trips then
    // take less time, and the guest sends faster over TCP, but transfers fewer small
    // packets per second. It requires NetworkTap and /dev/vhost-net, and excludes
    // rate limits for the card, Metadata and the maximum size of Memory.
    Vhost bool `json:"vhost,omitempty"`

    // Reach is the allowlist of destinations, for all backends except NetworkTap.
    // The entries are "internet" for all public addresses, "dns" for the name
    // server of the guest, "everything", domain names such as "github.com" or
    // "*.github.com", and addresses such as "10.0.0.0/8" or "tcp:10.0.0.5:5432".
    // Nil allows everything, and an empty list blocks everything. Responses to the
    // host are always allowed.
    Reach []string `json:"reach,omitzero"`

    // Socket is the path of the Unix socket of a running passt process, for
    // NetworkUser. Kiln connects to it once for each start of the VM. By default,
    // Kiln starts passt itself.
    Socket string `json:"socket,omitempty"`

    // Ports contains the published ports, for NetworkUser without a Socket.
    // "8080:80" forwards port 8080 of the host's loopback address to port 80 of the
    // guest. "0.0.0.0:8080:80" accepts connections on every IPv4 address of the
    // host, and on macOS also on every IPv6 address. "udp:5353:53" forwards UDP.
    Ports []string `json:"ports,omitempty"`

    // ReceiveRateLimit limits the traffic to the guest. The host drops frames when
    // its queue is full.
    ReceiveRateLimit *RateLimit `json:"receive_rate_limit,omitempty"`

    // SendRateLimit limits the traffic from the guest. Excess frames wait in the
    // guest, whose network stack then sends more slowly.
    SendRateLimit *RateLimit `json:"send_rate_limit,omitempty"`

    // RateLimitGroup is the name of a shared rate limit in the RateLimits of the
    // [Spec]. It applies to the sum of both directions.
    RateLimitGroup string `json:"rate_limit_group,omitempty"`
}
```

<a name="kiln.NetworkBackend"></a>
### type NetworkBackend

NetworkBackend is the kind of network that a network card is connected to.

```go
type NetworkBackend string
```

<a name="kiln.NetworkTap"></a><a name="kiln.NetworkAutomatic"></a><a name="kiln.NetworkUser"></a>

The kinds of networks.

```go
const (
    // NetworkTap is an existing tap device, which is the default.
    NetworkTap NetworkBackend = "tap"

    // NetworkAutomatic is a network that Kiln creates and deletes with the VM. The
    // guest can reach the same destinations as the host, and only the host can
    // reach the guest, at an address in [VM.Addresses]. It requires root
    // privileges.
    NetworkAutomatic NetworkBackend = "automatic"

    // NetworkUser is a userspace network stack: passt, or gvproxy on macOS. Kiln
    // starts it, and it ends with the VM. On Linux, it can also already run at
    // Socket. It requires no privileges. The host reaches only the published
    // Ports of the guest.
    NetworkUser NetworkBackend = "user"
)
```

<a name="kiln.NetworkOption"></a>
### type NetworkOption

NetworkOption is the type of [WithNetwork](#kiln.WithNetwork), which applies to a new and to a restored VM.

```go
type NetworkOption struct {
    // contains filtered or unexported fields
}
```

<a name="kiln.WithNetwork"></a>
#### func WithNetwork

```go
func WithNetwork(id string, network ChildNetwork) NetworkOption
```

WithNetwork connects the network card with this ID, which must have the backend [NetworkAutomatic](#kiln.NetworkAutomatic), to a network that [CreateNetworks](#kiln.CreateNetworks) has created. A Kiln process in a jail cannot create such a network itself:

```go
card := kiln.Network{ID: "net0", Backend: kiln.NetworkAutomatic}
networks, err := kiln.CreateNetworks(ctx, exec.Command("kiln"), card, 1)
if err != nil {
	return err
}
defer networks[0].Close()
spec.Networks = []kiln.Network{card}
vm, err := client.Run(ctx, spec, kiln.WithNetwork(card.ID, networks[0]))
```

The VM has its own copies of the files, so close the network afterwards.

<a name="kiln.NetworkOverrides"></a>
### type NetworkOverrides

NetworkOverrides contains the host side of a network card.

```go
type NetworkOverrides struct {
    // Backend is the kind of network. The default is NetworkTap if Tap is set, and
    // NetworkUser if Socket is set.
    Backend NetworkBackend `json:"backend,omitempty"`

    // Tap is the name of the tap device. Its MTU must equal that of the saved
    // network.
    Tap string `json:"tap,omitempty"`

    // Vhost has the host kernel serve the queues, or not. Nil leaves it unchanged,
    // but a Backend other than NetworkTap disables it.
    Vhost *bool `json:"vhost,omitempty"`

    // Reach is the allowlist of destinations. Nil leaves it unchanged.
    Reach []string `json:"reach,omitzero"`

    // Socket is the path of the Unix socket of a running passt process, for
    // NetworkUser. It replaces the published ports.
    Socket string `json:"socket,omitempty"`

    // Ports contains all published ports of a NetworkUser network. Nil leaves them
    // unchanged.
    Ports []string `json:"ports,omitzero"`

    // ReceiveRateLimit limits the traffic to the guest.
    ReceiveRateLimit *RateLimit `json:"receive_rate_limit,omitempty"`

    // SendRateLimit limits the traffic from the guest.
    SendRateLimit *RateLimit `json:"send_rate_limit,omitempty"`

    // RateLimitGroup is the name of a shared rate limit.
    RateLimitGroup string `json:"rate_limit_group,omitempty"`
}
```

<a name="kiln.NetworkUpdate"></a>
### type NetworkUpdate

NetworkUpdate contains the new settings of a network card.

```go
type NetworkUpdate struct {
    // Reach is the new allowlist of destinations, as in [Network]. It requires a
    // network that Kiln has created, and also applies to existing connections. Nil
    // leaves the allowlist unchanged, and an empty list blocks everything.
    Reach []string `json:"reach,omitzero"`

    // ReceiveRateLimit limits the traffic to the guest. A limit without any field
    // removes the limit.
    ReceiveRateLimit *RateLimit `json:"receive_rate_limit,omitempty"`

    // SendRateLimit limits the traffic from the guest. A limit without any field
    // removes the limit.
    SendRateLimit *RateLimit `json:"send_rate_limit,omitempty"`
}
```

<a name="kiln.NewOverlay"></a>
### type NewOverlay

NewOverlay is a new overlay for a disk, which receives all later writes of the guest. Exactly one of the fields is set.

```go
type NewOverlay struct {
    // Path is the path of a file that does not exist yet.
    Path string

    // TemporaryDirectory is the directory for an unnamed overlay that is deleted
    // with the VM.
    TemporaryDirectory string
}
```

<a name="kiln.OnDiskTimeout"></a>
### type OnDiskTimeout

OnDiskTimeout is the action if a read exceeds the timeout of a disk server.

```go
type OnDiskTimeout string
```

<a name="kiln.DiskTimeoutFail"></a><a name="kiln.DiskTimeoutStop"></a>

The actions if a read exceeds the timeout of a disk server.

```go
const (
    // DiskTimeoutFail lets the read fail with an I/O error, which is the default.
    // Many file systems become read-only in this case.
    DiskTimeoutFail OnDiskTimeout = "fail"

    // DiskTimeoutStop stops the VM. The guest never sees an error.
    DiskTimeoutStop OnDiskTimeout = "stop"
)
```

<a name="kiln.OnPanic"></a>
### type OnPanic

OnPanic is the action when the guest kernel panics.

```go
type OnPanic string
```

<a name="kiln.OnPanicContinue"></a><a name="kiln.OnPanicStop"></a>

The actions when a guest kernel panics.

```go
const (
    // OnPanicContinue lets the guest continue, which is the default. Its kernel
    // can save a crash dump, and then reboots or halts. The VM of a halted guest
    // keeps running.
    OnPanicContinue OnPanic = "continue"

    // OnPanicStop stops the VM at once.
    OnPanicStop OnPanic = "stop"
)
```

<a name="kiln.OnReboot"></a>
### type OnReboot

OnReboot is the action when the guest reboots.

```go
type OnReboot string
```

<a name="kiln.OnRebootStop"></a><a name="kiln.OnRebootRestart"></a>

The actions when a guest reboots.

```go
const (
    // OnRebootStop stops the VM, which is the default. A kernel panic also reboots
    // the guest, unless the kernel is configured otherwise.
    OnRebootStop OnReboot = "stop"

    // OnRebootRestart reboots the guest in the same VM.
    OnRebootRestart OnReboot = "restart"
)
```

<a name="kiln.OnStop"></a>
### type OnStop

OnStop is the action of the process of a VM when the VM has stopped.

```go
type OnStop string
```

<a name="kiln.OnStopStay"></a><a name="kiln.OnStopExit"></a>

The actions when a VM has stopped.

```go
const (
    // OnStopStay keeps the process running until the VM is deleted, so that
    // clients can read the reason for the stop. It is the default for a VM that a
    // client created.
    OnStopStay OnStop = "stay"

    // OnStopExit ends the process. Its exit code indicates the reason for the stop.
    OnStopExit OnStop = "exit"
)
```

<a name="kiln.Overrides"></a>
### type Overrides

Overrides contains the settings of a restored VM that differ from those of the saved VM. It has only the fields of a [Spec](#kiln.Spec) that can change without the guest noticing. Missing fields stay unchanged.

```go
type Overrides struct {
    // Name is the name of the VM.
    Name string `json:"name,omitempty"`

    // Boot contains the files for the next boot of the VM.
    Boot BootOverrides `json:"boot,omitzero"`

    // Memory contains the memory settings.
    Memory MemoryOverrides `json:"memory,omitzero"`

    // Balloon contains the balloon settings, if the VM has a balloon.
    Balloon *BalloonOverrides `json:"balloon,omitempty"`

    // Disks contains the disk settings, by ID.
    Disks map[string]DiskOverrides `json:"disks,omitempty"`

    // Networks contains the network card settings, by ID.
    Networks map[string]NetworkOverrides `json:"networks,omitempty"`

    // Shares contains the settings of shared directories, by tag.
    Shares map[string]ShareOverrides `json:"shares,omitempty"`

    // VhostUser contains the settings of vhost-user devices, by ID.
    VhostUser map[string]VhostUserOverrides `json:"vhost_user,omitempty"`

    // Pmem contains the settings of pmem devices, by ID.
    Pmem map[string]PmemOverrides `json:"pmem,omitempty"`

    // Vsock contains the vsock settings.
    Vsock *VsockOverrides `json:"vsock,omitempty"`

    // Serial contains the serial port settings. If it has an output, it replaces
    // all settings of the saved VM.
    Serial Serial `json:"serial,omitzero"`

    // Lifecycle contains the lifecycle settings.
    Lifecycle LifecycleOverrides `json:"lifecycle,omitzero"`

    // IO contains the I/O settings.
    IO  IO  `json:"io,omitzero"`

    // RateLimits contains shared rate limits, by name. They are added to those of
    // the saved VM, and replace those with the same name.
    RateLimits map[string]RateLimit `json:"rate_limits,omitempty"`

    // Metadata replaces the document that the guest can read about itself. Nil
    // leaves it unchanged.
    Metadata map[string]any `json:"metadata,omitzero"`
}
```

<a name="kiln.OverridesOption"></a>
### type OverridesOption

OverridesOption is the type of [WithOverrides](#kiln.WithOverrides), which applies to a restore and to a migration.

```go
type OverridesOption struct {
    // contains filtered or unexported fields
}
```

<a name="kiln.WithOverrides"></a>
#### func WithOverrides

```go
func WithOverrides(overrides Overrides) OverridesOption
```

WithOverrides specifies the settings that differ from those of the saved or migrated VM.

<a name="kiln.PausedOption"></a>
### type PausedOption

PausedOption is the type of [Paused](#kiln.Paused), which applies to a restore and to a fork.

```go
type PausedOption struct{}
```

<a name="kiln.Paused"></a>
#### func Paused

```go
func Paused() PausedOption
```

Paused leaves the VMs that [Client.Restore](#kiln.Client.Restore) or [Client.Fork](#kiln.Client.Fork) create paused, until [Client.Resume](#kiln.Client.Resume) is called.

<a name="kiln.Pmem"></a>
### type Pmem

Pmem is an image file or block device that the guest accesses as persistent memory, without a copy in its own page cache if it mounts the file system with "dax".

```go
type Pmem struct {
    // ID is the ID of the device. The default for the first device is "pmem0".
    ID  string `json:"id,omitempty"`

    // Path is the path of the raw image or block device. If it is writable, its
    // size must be a multiple of 2 MiB.
    Path string `json:"path"`

    // ReadOnly prevents writes of the guest. Any number of VMs can then use the
    // same image, and share its pages in the memory of the host. A writable image
    // belongs to one VM.
    ReadOnly bool `json:"read_only,omitempty"`

    // RateLimit is the rate limit for syncs of the image: only Operations and
    // OperationsBurst. Reads and writes cannot be limited, because the guest
    // accesses the memory directly.
    RateLimit *RateLimit `json:"rate_limit,omitempty"`
}
```

<a name="kiln.PmemOverrides"></a>
### type PmemOverrides

PmemOverrides contains the host side of a pmem device.

```go
type PmemOverrides struct {
    // Path is the path of the image or block device. Its size and contents must be
    // the same as at the time of the snapshot.
    Path string `json:"path,omitempty"`

    // RateLimit is the rate limit for syncs of the image. An empty limit removes it.
    RateLimit *RateLimit `json:"rate_limit,omitempty"`
}
```

<a name="kiln.PmemUpdate"></a>
### type PmemUpdate

PmemUpdate contains the new settings of a pmem device.

```go
type PmemUpdate struct {
    // RateLimit limits the syncs of the image, with Operations and
    // OperationsBurst only. A limit without any field removes the limit.
    RateLimit *RateLimit `json:"rate_limit,omitempty"`
}
```

<a name="kiln.Process"></a>
### type Process

Process is a Kiln process that [Launch](#kiln.Launch) or [LaunchInJail](#kiln.LaunchInJail) started, together with a client for its API.

```go
type Process struct {
    *Client
    // contains filtered or unexported fields
}
```

<a name="kiln.Launch"></a>
#### func Launch

```go
func Launch(ctx context.Context, command *exec.Cmd, socket string) (*Process, error)
```

Launch starts a Kiln process with an API socket, and waits until it accepts connections.

The command contains the program, such as exec.Command("kiln"), and optional process attributes, such as files, environment variables or a user. Launch adds the arguments. The standard output receives the output of the guest, unless the spec says otherwise. If Stderr is not set, an error of Launch contains the messages of Kiln.

If another process listens on the socket, Launch waits for up to 500 ms, because a killed process can release its socket late. Then it returns [ErrSocketInUse](#kiln.ErrSocketInUse).

The program must have the version of this package or a later one.

The context applies only to the start. The process ends when its VM is deleted, and survives the end of this program.

<a name="kiln.LaunchInJail"></a>
#### func LaunchInJail

```go
func LaunchInJail(ctx context.Context, command *exec.Cmd, jail Jail) (*Process, error)
```

LaunchInJail starts a Kiln process in a jail, and waits until its API is available. It requires root privileges, which the process drops before it serves the API.

Otherwise it behaves like [Launch](#kiln.Launch). The PID of the process stays the same.

<a name="kiln.Process.Exited"></a>
#### func (\*Process) Exited

```go
func (p *Process) Exited(ctx context.Context) error
```

Exited waits until the process has ended, which happens when its VM is deleted. It returns the error of [exec.Cmd.Wait](https://pkg.go.dev/os/exec#Cmd.Wait). It is safe for concurrent use.

<a name="kiln.Process.Kill"></a>
#### func (\*Process) Kill

```go
func (p *Process) Kill() error
```

Kill kills the process together with its VM.

The command of the launch can be a wrapper that runs Kiln in another process, such as sudo or a shell script, and that does not pass SIGKILL on. Kill then deletes the VM over the API, and kills the wrapper if it has not ended after 1 s. A process of Kiln that has no VM yet only ends if the wrapper passes SIGTERM on.

<a name="kiln.Process.PID"></a>
#### func (\*Process) PID

```go
func (p *Process) PID() int
```

PID returns the process ID.

<a name="kiln.RateLimit"></a>
### type RateLimit

RateLimit limits the I/O of a device or a group of devices. Excess I/O is delayed. A RateLimit without any field is no limit.

```go
type RateLimit struct {
    // Bandwidth is the maximum number of bytes per second.
    Bandwidth ByteSize `json:"bandwidth,omitempty"`

    // BandwidthBurst is the maximum number of bytes in a burst after a period of
    // lower use. The default is the amount for 100 ms.
    BandwidthBurst ByteSize `json:"bandwidth_burst,omitempty"`

    // Operations is the maximum number of disk requests or network frames per
    // second, regardless of their size.
    Operations uint32 `json:"operations,omitempty"`

    // OperationsBurst is the maximum number of operations in a burst after a
    // period of lower use. The default is the amount for 100 ms.
    OperationsBurst uint32 `json:"operations_burst,omitempty"`
}
```

<a name="kiln.RestoreOption"></a>
### type RestoreOption

RestoreOption is an option of [Client.Restore](#kiln.Client.Restore).

```go
type RestoreOption interface {
    // contains filtered or unexported methods
}
```

<a name="kiln.WithClockContinued"></a>
#### func WithClockContinued

```go
func WithClockContinued() RestoreOption
```

WithClockContinued continues the clock of the guest from the time of the snapshot. Its wall clock is then behind until the guest sets it. By default, the clock is correct, as if the guest had been paused.

<a name="kiln.WithDiskServer"></a>
#### func WithDiskServer

```go
func WithDiskServer(server LayerServer) RestoreOption
```

WithDiskServer reads the disks in the snapshot and its parents from a disk server on demand, which implements the disk server protocol. Their directories then need not contain the files of the disks. The file of the disk "root" in the snapshot ID is the image "ID/disk-root" of the server. The VM and its later snapshots need these images as long as they exist.

<a name="kiln.WithMemoryLoaded"></a>
#### func WithMemoryLoaded

```go
func WithMemoryLoaded() RestoreOption
```

WithMemoryLoaded loads all memory before the guest runs. The snapshot can then be deleted after the restore. By default, each page is loaded on first access. The guest then runs immediately, and the snapshot must stay unchanged during the lifetime of the VM.

<a name="kiln.WithMemoryServer"></a>
#### func WithMemoryServer

```go
func WithMemoryServer(socket string, timeout time.Duration) RestoreOption
```

WithMemoryServer loads the memory from a memory server, which listens on a Unix socket and implements the memory server protocol. "/dev/fd/N" is an open connection of this program to the server. The directory of the snapshot then needs only the file "state". If the server takes longer than the timeout to deliver a page that the guest waits for, the VM is killed. Zero means the default of Kiln, which is one minute.

<a name="kiln.WithParents"></a>
#### func WithParents

```go
func WithParents(directories ...string) RestoreOption
```

WithParents specifies the directories of all ancestors of an incremental snapshot, up to a full one, in any order. "/dev/fd/N" is an open directory of this program.

<a name="kiln.WithSnapshotFiles"></a>
#### func WithSnapshotFiles

```go
func WithSnapshotFiles(files map[string]string) RestoreOption
```

WithSnapshotFiles specifies open files of this program in place of files of the snapshot and its parents, for example if the user of the Kiln process cannot read these. Each key is the path of a file in one of the directories, such as "/snapshots/web/memory", and each value is an open file, such as "/dev/fd/5". The files must be regular ones that are open for reading only. Kiln opens all other files of the snapshots by their paths.

<a name="kiln.Serial"></a>
### type Serial

Serial is the serial port of a VM.

```go
type Serial struct {
    // Output is the destination of the output.
    Output SerialOutput `json:"output,omitempty"`

    // Path is the path of the file or FIFO.
    Path string `json:"path,omitempty"`

    // Keep is the amount of the newest output that a file keeps. The default is no
    // limit.
    Keep ByteSize `json:"keep,omitempty"`

    // RateLimit limits the output. Only Bandwidth and BandwidthBurst apply. The
    // guest never blocks: the oldest excess output is dropped.
    RateLimit *RateLimit `json:"rate_limit,omitempty"`
}
```

<a name="kiln.SerialOutput"></a>
### type SerialOutput

SerialOutput is the destination of the output of a serial port.

```go
type SerialOutput string
```

<a name="kiln.SerialTerminal"></a><a name="kiln.SerialFile"></a><a name="kiln.SerialFIFO"></a><a name="kiln.SerialNone"></a>

The destinations of the output of a serial port.

```go
const (
    // SerialTerminal connects the serial port to the standard output and the
    // standard input of the Kiln process. It is the default.
    SerialTerminal SerialOutput = "terminal"

    // SerialFile is a file.
    SerialFile SerialOutput = "file"

    // SerialFIFO is a FIFO, which is created if it does not exist. Without a
    // reader, the oldest output is dropped, and the guest does not block.
    SerialFIFO SerialOutput = "fifo"

    // SerialNone discards the output.
    SerialNone SerialOutput = "none"
)
```

<a name="kiln.SerialUpdate"></a>
### type SerialUpdate

SerialUpdate contains the new settings of the console.

```go
type SerialUpdate struct {
    // RateLimit limits the output of the guest. A limit without any field removes
    // the limit.
    RateLimit *RateLimit `json:"rate_limit,omitempty"`
}
```

<a name="kiln.Share"></a>
### type Share

Share is a host directory that the guest can mount with virtio-fs.

```go
type Share struct {
    // Tag is the name by which the guest mounts the directory, as in "mount -t
    // virtiofs share0 /mnt". The default for the first share is "share0".
    Tag string `json:"tag,omitempty"`

    // Path is the directory on the host. Forks and restored VMs share the same
    // directory, not a copy.
    Path string `json:"path"`

    // ReadOnly makes the directory read-only for the guest.
    ReadOnly bool `json:"read_only,omitempty"`

    // ExtendedAttributes lets the guest use extended attributes, for example
    // for file capabilities or an overlay file system. The guest then sends
    // more requests, which makes writes to many small files slower.
    ExtendedAttributes bool `json:"extended_attributes,omitempty"`
}
```

<a name="kiln.ShareOverrides"></a>
### type ShareOverrides

ShareOverrides contains the host side of a shared directory.

```go
type ShareOverrides struct {
    // Path is the directory on the host. The files that the guest has open must
    // exist there under the same names.
    Path string `json:"path,omitempty"`
}
```

<a name="kiln.Snapshot"></a>
### type Snapshot

Snapshot describes a snapshot.

```go
type Snapshot struct {
    // ID is the unique ID of the snapshot.
    ID  string `json:"id"`

    // Parent is the ID of the parent, for an incremental snapshot.
    Parent string `json:"parent,omitempty"`

    // Kiln is the version of Kiln that created the snapshot.
    Kiln string `json:"kiln"`

    // Architecture is the architecture of the guest.
    Architecture string `json:"architecture"`

    // Created is the creation time.
    Created time.Time `json:"created"`

    // MemorySize is the length of the guest memory in the snapshot. For a VM
    // with a maximum memory size, it includes the range for more memory, which is
    // a multiple of 2 GiB. It can therefore exceed the maximum, but the unused
    // part takes no disk space.
    MemorySize ByteSize `json:"memory_size"`

    // Disks contains the IDs of the disks in the snapshot.
    Disks []string `json:"disks,omitempty"`
}
```

<a name="kiln.SnapshotFormats"></a>
### type SnapshotFormats

SnapshotFormats contains the supported versions of the snapshot format.

```go
type SnapshotFormats struct {
    // Writes is the version that Kiln writes.
    Writes int `json:"writes"`

    // Reads contains the versions that Kiln can read.
    Reads []int `json:"reads"`
}
```

<a name="kiln.SnapshotOption"></a>
### type SnapshotOption

SnapshotOption is an option of [Client.Snapshot](#kiln.Client.Snapshot) and [Client.StreamSnapshot](#kiln.Client.StreamSnapshot).

```go
type SnapshotOption func(*snapshotOptions)
```

<a name="kiln.ChangesSince"></a>
#### func ChangesSince

```go
func ChangesSince(parent string) SnapshotOption
```

ChangesSince makes the snapshot incremental to the one with this ID, so that it contains only the changes since then. This must be the last snapshot of the VM, or the one that the VM was restored from if there is no later one. An incremental snapshot has a shorter pause and a smaller size. It requires [Memory.TrackChanges](#kiln.Memory).

<a name="kiln.WithDisks"></a>
#### func WithDisks

```go
func WithDisks() SnapshotOption
```

WithDisks includes the guest's writes to all disks with an overlay. The snapshot can then be restored while the original VM continues to run. By default, it contains only disks with a temporary overlay, which would otherwise be lost.

<a name="kiln.Spec"></a>
### type Spec

Spec describes a VM. Missing fields have the defaults of Kiln, and the spec of an existing VM contains all of them. All paths are absolute.

```go
type Spec struct {
    // Name is the name of the VM. It consists of at most 63 letters, digits, "-",
    // "_" and ".". The default is a generated name.
    Name string `json:"name,omitempty"`

    // Boot contains the boot settings.
    Boot Boot `json:"boot,omitzero"`

    // CPU contains the vCPU settings.
    CPU CPU `json:"cpu,omitzero"`

    // Memory contains the memory settings.
    Memory Memory `json:"memory,omitzero"`

    // Balloon is the balloon device, which returns guest memory to the host. By
    // default, there is none.
    Balloon *Balloon `json:"balloon,omitempty"`

    // Disks contains the disks. In Linux, the first is /dev/vda.
    Disks []Disk `json:"disks,omitempty"`

    // Networks contains the network cards.
    Networks []Network `json:"networks,omitempty"`

    // Shares contains the shared host directories, which the guest mounts with
    // virtio-fs.
    Shares []Share `json:"shares,omitempty"`

    // VhostUser contains the virtio devices that other processes implement, over
    // the vhost-user protocol.
    VhostUser []VhostUser `json:"vhost_user,omitempty"`

    // HostDevices contains the PCI devices of the host that the guest uses with its
    // own drivers.
    HostDevices []HostDevice `json:"host_devices,omitempty"`

    // Pmem contains the images that the guest accesses as persistent memory, over
    // virtio-pmem.
    Pmem []Pmem `json:"pmem,omitempty"`

    // Vsock is the vsock device for connections between the guest and the host.
    // [DialGuest] and [Agent] require it. By default, there is none.
    Vsock *Vsock `json:"vsock,omitempty"`

    // Serial is the serial port, which is the console.
    Serial Serial `json:"serial,omitzero"`

    // Lifecycle contains the actions for a stop, a reboot and a shutdown.
    Lifecycle Lifecycle `json:"lifecycle,omitzero"`

    // IO contains the I/O settings.
    IO  IO  `json:"io,omitzero"`

    // RateLimits contains rate limits that several devices share, by name. Devices
    // refer to them with RateLimitGroup.
    RateLimits map[string]RateLimit `json:"rate_limits,omitempty"`

    // Metadata is the document that the guest can read about itself over HTTP at
    // 169.254.169.254. It can be any JSON value of at most 64 KiB. It can also be
    // empty and be set later while the VM runs. If it is nil, there is no metadata
    // service.
    Metadata map[string]any `json:"metadata,omitzero"`
}
```

<a name="kiln.State"></a>
### type State

State is the lifecycle state of a VM.

```go
type State string
```

<a name="kiln.StateCreated"></a><a name="kiln.StateRunning"></a><a name="kiln.StatePaused"></a><a name="kiln.StateStopped"></a>

The lifecycle states of a VM.

```go
const (
    // StateCreated: the VM has not been started yet.
    StateCreated State = "created"

    // StateRunning: the VM is running.
    StateRunning State = "running"

    // StatePaused: the VM is paused and can be resumed.
    StatePaused State = "paused"

    // StateStopped: the VM has stopped and can be started again.
    StateStopped State = "stopped"
)
```

<a name="kiln.Stop"></a>
### type Stop

Stop describes the stop of a VM.

```go
type Stop struct {
    // Reason is the reason for the stop.
    Reason StopReason `json:"reason"`

    // Problem is the error, if there was one.
    Problem *Error `json:"problem,omitempty"`

    // ExitCode is the exit code of the program, if the VM was started from a container image and its
    // program has ended. For a program that a signal terminated, it is 128 plus the number of the
    // signal.
    ExitCode *int `json:"exit_code,omitempty"`
}
```

<a name="kiln.StopReason"></a>
### type StopReason

StopReason is the reason for the stop of a VM.

```go
type StopReason string
```

<a name="kiln.StopPoweredOff"></a><a name="kiln.StopRebooted"></a><a name="kiln.StopCrashed"></a><a name="kiln.StopKilled"></a><a name="kiln.StopFailed"></a><a name="kiln.StopMigrated"></a><a name="kiln.StopDeadline"></a>

The reasons of a stop.

```go
const (
    // StopPoweredOff: the guest powered off.
    StopPoweredOff StopReason = "powered-off"

    // StopRebooted: the guest rebooted.
    StopRebooted StopReason = "rebooted"

    // StopCrashed: the guest crashed.
    StopCrashed StopReason = "crashed"

    // StopKilled: a client or a signal killed the VM.
    StopKilled StopReason = "killed"

    // StopFailed: Kiln or the host failed.
    StopFailed StopReason = "failed"

    // StopMigrated: the VM was migrated to another process, which continues to
    // run it.
    StopMigrated StopReason = "migrated"

    // StopDeadline: the deadline of the VM passed, and its action is
    // [DeadlineStop].
    StopDeadline StopReason = "deadline"
)
```

<a name="kiln.TerminalSize"></a>
### type TerminalSize

TerminalSize is the size of a terminal in characters.

```go
type TerminalSize struct {
    // Rows is the number of lines.
    Rows uint16 `json:"rows"`

    // Columns is the number of characters in a line.
    Columns uint16 `json:"columns"`
}
```

<a name="kiln.TokenCredentials"></a>
### type TokenCredentials

TokenCredentials are the credentials of a client for a gateway that identifies its clients by access tokens. Printed with the package fmt, they do not contain the token.

```go
type TokenCredentials struct {
    // Token is the access token, which the client sends as a bearer token (RFC
    // 6750). White space at both ends is ignored, so the content of a file can be
    // used unchanged.
    Token string `json:"-"`

    // HostAuthority is the path of a PEM file with the certificates of the
    // authorities that sign the certificate of the gateway. The client then trusts
    // no other authority. If it is empty, the client trusts those of the operating
    // system.
    HostAuthority string
}
```

<a name="kiln.TokenCredentials.Format"></a>
#### func (TokenCredentials) Format

```go
func (c TokenCredentials) Format(state fmt.State, _ rune)
```

Format prints the credentials without the token.

<a name="kiln.Update"></a>
### type Update

Update contains the settings of a VM to change. Missing settings stay unchanged. Only the deadline of a stopped VM can change.

```go
type Update struct {
    // CPU contains the vCPU settings.
    CPU *CPUUpdate `json:"cpu,omitempty"`

    // Memory contains the memory settings.
    Memory *MemoryUpdate `json:"memory,omitempty"`

    // Balloon contains the balloon settings.
    Balloon *BalloonOverrides `json:"balloon,omitempty"`

    // Disks contains the disk settings, by ID. They are applied one after
    // the other. If one fails, the previous changes remain in effect.
    Disks map[string]DiskUpdate `json:"disks,omitempty"`

    // Pmem contains the settings of the pmem devices, by ID.
    Pmem map[string]PmemUpdate `json:"pmem,omitempty"`

    // Networks contains the network card settings, by ID.
    Networks map[string]NetworkUpdate `json:"networks,omitempty"`

    // Serial contains the console settings.
    Serial *SerialUpdate `json:"serial,omitempty"`

    // Lifecycle contains the reactions to lifecycle events. It is applied after
    // all other settings, so a failed request does not extend the deadline.
    Lifecycle *LifecycleUpdate `json:"lifecycle,omitempty"`

    // RateLimits contains the shared rate limits, by name.
    RateLimits map[string]RateLimit `json:"rate_limits,omitempty"`

    // Metadata replaces the document that the guest can read about itself. The VM
    // must have been created with metadata, which can be empty.
    Metadata map[string]any `json:"metadata,omitzero"`
}
```

<a name="kiln.VM"></a>
### type VM

VM is the state of a VM at the time of the response.

```go
type VM struct {
    // Name is the name of the VM.
    Name string `json:"name"`

    // State is the lifecycle state.
    State State `json:"state"`

    // Stop contains the reason for the stop, if the VM has stopped.
    Stop *Stop `json:"stop,omitempty"`

    // Panicked reports whether the guest kernel has panicked since its boot. The
    // guest can still run, or stay halted. It is false if the VM is stopped,
    // because Stop then contains the cause.
    Panicked bool `json:"panicked"`

    // Memory is the state of the guest memory, unless the VM has stopped.
    Memory *VMMemory `json:"memory,omitempty"`

    // CPU is the state of the vCPUs, unless the VM has stopped.
    CPU *VMCPU `json:"cpu,omitempty"`

    // Deadline is the state of the deadline, if the VM has one.
    Deadline *VMDeadline `json:"deadline,omitempty"`

    // Process is the host process of the VM.
    Process HostProcess `json:"process"`

    // Addresses contains the addresses at which the host reaches the guest, by
    // network card ID. Only networks that Kiln has created have such an address,
    // which differs from the one that the guest itself sees.
    Addresses map[string]netip.Addr `json:"addresses,omitempty"`

    // Disks contains the state of the disks, by ID.
    Disks map[string]VMDisk `json:"disks,omitempty"`

    // LostWrites contains the removed disks whose overlays lack writes that the
    // guest had not flushed, because the host could not write them. Each ID has the
    // error. A disk is no longer included after a device with its ID was added.
    LostWrites map[string]*Error `json:"lost_writes,omitempty"`

    // Spec is the spec of the VM, including all defaults.
    Spec Spec `json:"spec"`
}
```

<a name="kiln.VMCPU"></a>
### type VMCPU

VMCPU is the state of the vCPUs of a VM.

```go
type VMCPU struct {
    // Count is the number of vCPUs that the guest may use. It exceeds that in the
    // [Spec] until the guest has released the other vCPUs.
    Count int `json:"count"`
}
```

<a name="kiln.VMDeadline"></a>
### type VMDeadline

VMDeadline is the state of the deadline of a VM.

```go
type VMDeadline struct {
    // TimeLeftMS is the remaining time in milliseconds. If it is zero, the
    // deadline has passed, and the VM cannot run until a client extends or removes
    // the deadline.
    TimeLeftMS int64 `json:"time_left_ms"`
}
```

<a name="kiln.VMDisk"></a>
### type VMDisk

VMDisk is the state of a disk of a VM.

```go
type VMDisk struct {
    // Size is the current size of the disk.
    Size ByteSize `json:"size"`
}
```

<a name="kiln.VMMemory"></a>
### type VMMemory

VMMemory is the state of the memory of a VM.

```go
type VMMemory struct {
    // State is the state of the memory restore.
    State MemoryState `json:"state"`

    // Missing is the size of the memory that is not loaded yet, for
    // [MemoryRestoring].
    Missing ByteSize `json:"missing,omitempty"`

    // Size is the current memory size of the guest. It differs from that in the
    // [Spec] while the guest changes its size.
    Size ByteSize `json:"size,omitempty"`
}
```

<a name="kiln.Version"></a>
### type Version

Version describes a version of Kiln and its features on this host.

```go
type Version struct {
    // Version is the version of Kiln.
    Version string `json:"version"`

    // API is the version of the API. Additions increase the second number.
    API string `json:"api"`

    // Features contains the features that VMs can use on this host. It is empty if
    // the host cannot run VMs.
    Features []Feature `json:"features"`

    // SnapshotFormat contains the supported versions of the snapshot format.
    SnapshotFormat SnapshotFormats `json:"snapshot_format"`

    // MemoryProtocol contains the supported versions of the memory server
    // protocol.
    MemoryProtocol []int `json:"memory_protocol"`

    // LaunchID is the ID that the option --launch-id gave to the process. It is
    // empty without this option.
    LaunchID string `json:"launch_id"`
}
```

<a name="kiln.Version.Has"></a>
#### func (\*Version) Has

```go
func (v *Version) Has(feature Feature) bool
```

Has returns whether VMs can use a feature. Prefer it to a comparison of versions, because the features also depend on the host.

<a name="kiln.VhostUser"></a>
### type VhostUser

VhostUser is a virtio device that another process implements, the back end. Kiln connects to it over the vhost-user protocol. The back end has access to the whole memory of the guest.

```go
type VhostUser struct {
    // ID is the ID of the device. The default for the first device is "vhost0".
    ID  string `json:"id,omitempty"`

    // Type is the device type.
    Type VhostUserType `json:"type"`

    // Socket is the path of the Unix socket on which the back end listens. The back
    // end must be running before the VM is created or the device is added, and can be
    // restarted while the VM runs.
    Socket string `json:"socket"`

    // Queues is the number of queues, including those that are not for requests. The
    // default is the minimum for the type. Only VhostUserBlock, VhostUserNetwork,
    // VhostUserFileSystem and VhostUserSCSI support more. A VhostUserNetwork device
    // has two queues for each queue pair. Its control queue, which Kiln serves, is
    // not included.
    Queues int `json:"queues,omitempty"`

    // QueueSize is the maximum number of descriptors in each queue: a power of two
    // from 16 to 1024. The default is 256.
    QueueSize int `json:"queue_size,omitempty"`

    // MAC is the MAC address, for VhostUserNetwork. The default is a generated
    // address.
    MAC string `json:"mac,omitempty"`
}
```

<a name="kiln.VhostUserOverrides"></a>
### type VhostUserOverrides

VhostUserOverrides contains the host side of a vhost-user device.

```go
type VhostUserOverrides struct {
    // Socket is the path of the Unix socket on which the back end listens. The back
    // end must provide the same device as at the time of the snapshot.
    Socket string `json:"socket,omitempty"`
}
```

<a name="kiln.VhostUserType"></a>
### type VhostUserType

VhostUserType is the type of a virtio device that another process implements.

```go
type VhostUserType string
```

<a name="kiln.VhostUserBlock"></a><a name="kiln.VhostUserNetwork"></a><a name="kiln.VhostUserFileSystem"></a><a name="kiln.VhostUserSCSI"></a><a name="kiln.VhostUserEntropy"></a><a name="kiln.VhostUserConsole"></a><a name="kiln.VhostUserSound"></a><a name="kiln.VhostUserI2C"></a><a name="kiln.VhostUserGPIO"></a>

```go
const (
    // VhostUserBlock is a disk, such as one of SPDK or qemu-storage-daemon.
    VhostUserBlock VhostUserType = "block"

    // VhostUserNetwork is a network card, such as one of passt, DPDK or Open
    // vSwitch.
    VhostUserNetwork VhostUserType = "network"

    // VhostUserFileSystem is a file system, such as one of virtiofsd.
    VhostUserFileSystem VhostUserType = "file-system"

    // VhostUserSCSI is a SCSI host bus adapter.
    VhostUserSCSI VhostUserType = "scsi"

    // VhostUserEntropy is an entropy source.
    VhostUserEntropy VhostUserType = "entropy"

    // VhostUserConsole is a console.
    VhostUserConsole VhostUserType = "console"

    // VhostUserSound is a sound card.
    VhostUserSound VhostUserType = "sound"

    // VhostUserI2C is an I2C adapter.
    VhostUserI2C VhostUserType = "i2c"

    // VhostUserGPIO is a GPIO controller.
    VhostUserGPIO VhostUserType = "gpio"
)
```

<a name="kiln.Vsock"></a>
### type Vsock

Vsock is the vsock device of a VM.

```go
type Vsock struct {
    // Socket is the path of the socket for connections from the host to the guest.
    // Kiln creates it.
    Socket string `json:"socket,omitempty"`

    // CID is the vsock context ID of the guest. The default is 3.
    CID uint32 `json:"cid,omitempty"`

    // HostPorts contains the sockets on the host that the guest can connect to, by
    // port. All other ports are closed.
    HostPorts map[uint32]string `json:"host_ports,omitempty"`
}
```

<a name="kiln.VsockOverrides"></a>
### type VsockOverrides

VsockOverrides contains the host side of the vsock device.

```go
type VsockOverrides struct {
    // Socket is the path of the socket for connections from the host to the guest.
    Socket string `json:"socket,omitempty"`

    // CID is the vsock context ID of the guest. The guest is notified of a new
    // one.
    CID uint32 `json:"cid,omitempty"`

    // HostPorts contains all sockets on the host that the guest can connect to, by
    // port. Nil leaves them unchanged.
    HostPorts map[uint32]string `json:"host_ports,omitzero"`
}
```

<a name="kiln.WorkingSet"></a>
### type WorkingSet

WorkingSet is the memory that a VM has accessed since it was restored.

```go
type WorkingSet struct {
    // Snapshot is the ID of the snapshot that the VM was restored from.
    Snapshot string `json:"snapshot"`

    // ReadSize is the size of the memory that the VM has only read.
    ReadSize ByteSize `json:"read_size"`

    // WrittenSize is the size of the memory that the VM has written.
    WrittenSize ByteSize `json:"written_size"`
}
```


## Package memoryserver

```go
import "github.com/konradasb/kiln/sdk/go/memoryserver"
```

Package memoryserver implements a memory server for lazy restores of Kiln.

A VM can be restored before its memory is on the host. Kiln then requests each page from a memory server when the guest first accesses it. This package implements such a server, independently of the storage of the memory, which can be object storage, a cache or another host. The caller provides a function that fetches a chunk:

```go
server := memoryserver.Server{
	Open: func(ctx context.Context, vm memoryserver.VM) (*memoryserver.Memory, error) {
		manifest, err := store.Manifest(ctx, vm.Snapshot)
		if err != nil {
			return nil, err
		}
		return &memoryserver.Memory{
			Size:      manifest.MemoryBytes,
			ChunkSize: 2 << 20,
			Identity:  manifest.Digest,
			IsZero:    manifest.IsZero,
			Fetch: func(ctx context.Context, index int) (memoryserver.Chunk, error) {
				data, err := store.Get(ctx, manifest.Chunks[index])
				return memoryserver.Bytes(data), err
			},
		}, nil
	},
}
listener, err := memoryserver.Listen("/run/memory.sock")
if err != nil {
	return err
}
return server.Serve(ctx, listener)
```

The snapshot is then restored with kiln.WithMemoryServer.

Chunks that a vCPU waits for have priority. The others are prefetched in the order that Kiln and [Memory.Ahead](#memoryserver.Memory) specify.

If a chunk cannot be fetched, the VM is killed, because a guest cannot continue with a part of its memory missing. Fetch should therefore retry as long as success is possible.

A server can be restarted while VMs load their memory, if [Memory.Identity](#memoryserver.Memory) is set. The VMs connect to the next server at the same path, which fetches only the chunks that they do not have. Until then, their guests wait for missing memory, but not longer than the timeout in kiln.WithMemoryServer. The next server must not change a file from which the previous one has offered chunks.

VM processes are untrusted, because a guest may have taken one over. The package therefore limits what a VM process can do to the server and to other VMs:

  - An invalid message ends the connection.
  - The server processes no further messages of a VM that does not read the answers.
  - At most 64 chunks are fetched or offered at the same time for each VM.
  - A process can have at most 256 connections by default, so it cannot use up the open files of the server.
  - A VM receives the file of a chunk for reading only. This is not effective if the VM process has permission to open the file for writing. Run it as another user, for example in a jail.

The caller has to do the rest:

  - Create one socket for each VM if a VM must not read the content of others. A process that can connect to a socket can request every memory that Open returns, and Open does not know which VM asks.
  - Limit the number of processes of a forkable VM. The limit of connections applies to each process, and does not apply to one that is not visible in the PID namespace of the server.

A panic in a function of the caller ends only the connection that it belongs to, and is logged.

The file docs/memory-server-protocol.md in the repository of Kiln describes the protocol.

### Index of package memoryserver

- [`Listen`](#memoryserver.Listen)
- [`Chunk`](#memoryserver.Chunk): [`Bytes`](#memoryserver.Bytes), [`File`](#memoryserver.File), [`Zeros`](#memoryserver.Zeros)
- [`Memory`](#memoryserver.Memory)
- [`Server`](#memoryserver.Server): [`.Serve`](#memoryserver.Server.Serve), [`.ServeConnection`](#memoryserver.Server.ServeConnection)
- [`VM`](#memoryserver.VM)

<a name="memoryserver.Listen"></a>
### func Listen

```go
func Listen(path string) (*net.UnixListener, error)
```

Listen creates a socket for connections from Kiln. A process that can replace the socket controls the memory of the guests, so other users must not have write access to its directory.

The path must not exist. A server that was killed leaves its socket there. Remove it before the next call, but only if no other server uses it.

<a name="memoryserver.Chunk"></a>
### type Chunk

Chunk is the content of a chunk of memory. [File](#memoryserver.File), [Bytes](#memoryserver.Bytes) and [Zeros](#memoryserver.Zeros) create chunks.

```go
type Chunk struct {
    // contains filtered or unexported fields
}
```

<a name="memoryserver.Bytes"></a>
#### func Bytes

```go
func Bytes(data []byte) Chunk
```

Bytes returns a chunk with content from the memory of this program. It requires one more copy than [File](#memoryserver.File).

<a name="memoryserver.File"></a>
#### func File

```go
func File(file *os.File, offset int64, release func()) Chunk
```

File returns a chunk whose content starts at offset in a file. This is the fastest option, because Kiln reads the file directly. The file can be longer than the chunk. It must stay open and unchanged until release is called, which can be nil.

The VM process can read the whole file, not only the chunk. It receives a descriptor for reading, even if the file is also open for writing. In this case, the server removes the write permissions of all users except the owner, so the file must belong to the user of the server. A process can change the status flags of a descriptor, such as O\_DIRECT, for all its users. Therefore open the file separately for each VM.

<a name="memoryserver.Zeros"></a>
#### func Zeros

```go
func Zeros() Chunk
```

Zeros returns a chunk that contains only zeros.

<a name="memoryserver.Memory"></a>
### type Memory

Memory is the memory of one VM, which corresponds to the file "memory" of a full snapshot. It consists of chunks of equal size.

```go
type Memory struct {
    // Size is the memory size in bytes. It must equal that of the VM. Take it from
    // the snapshot rather than from [VM.MemoryBytes], because the memory use of the
    // server depends on it.
    Size int64
    // ChunkSize is the size of each chunk except the last, which can be shorter.
    // It must be a multiple of 4096. A multiple of 2 MiB allows huge pages, which
    // make the guest faster. A memory has at most 67,108,864 chunks.
    ChunkSize int64
    // Identity names the content, so that VMs survive a restart of the server. They
    // connect again, and continue only if the memory has the same identity. If it
    // is empty, they are killed when the server ends.
    //
    // The guest already has a part of the content, and would be corrupted by a part
    // of another one. The identity must therefore be different for each content. The
    // ID of the snapshot is sufficient if the content is stored under this ID and
    // never changes. Otherwise, use a hash. An identity has at most 256 bytes of
    // valid UTF-8.
    Identity string
    // Fetch returns the chunk with this index, starting with 0. It is called once
    // for each chunk, from several goroutines concurrently. Its context ends when
    // the chunk is no longer needed.
    Fetch func(ctx context.Context, index int) (Chunk, error)
    // IsZero returns whether a chunk is known to contain only zeros, so that it
    // does not need to be fetched. Such chunks use no memory until the guest
    // writes to them. IsZero can be nil.
    IsZero func(index int) bool
    // Ahead contains the chunks to prefetch, in descending order of priority. They
    // are fetched after those that Kiln specifies. Ahead can be empty.
    Ahead []int
    // Waited is called when the guest waits for a chunk, at most once for each
    // chunk and never concurrently. It must return immediately, and can be nil. It
    // is not called for chunks that were prefetched in time. The best Ahead for
    // the next restore of the same snapshot consists of this Ahead followed by the
    // chunks passed to Waited.
    Waited func(index int)
}
```

<a name="memoryserver.Server"></a>
### type Server

Server provides VMs with their memory.

```go
type Server struct {
    // Open returns the memory of a VM. An error kills the VM, which reports it.
    // The context ends when the VM ends or has received all of its memory.
    Open func(ctx context.Context, vm VM) (*Memory, error)
    // Parallel is the number of concurrent fetches for each VM. Zero means 16. At
    // most half of them are used to prefetch.
    Parallel int
    // ConnectionsPerProcess is the maximum number of concurrent connections of a
    // process. [Server.Serve] refuses further ones, so that one VM process cannot
    // use up the open files of the server. A VM has one connection. If your program
    // opens the connections of many VMs, and passes them to Kiln, set this to at
    // least the number of these VMs. Zero means 256.
    ConnectionsPerProcess int
    // Log receives the errors of [Server.Serve]. Nil means [slog.Default].
    Log *slog.Logger
}
```

<a name="memoryserver.Server.Serve"></a>
#### func (\*Server) Serve

```go
func (s *Server) Serve(ctx context.Context, listener *net.UnixListener) error
```

Serve provides all connecting VMs with their memory until the context ends. It then closes the listener, and returns after all connections have ended. VMs that have not received all of their memory by then connect to the next server at the same path, or are killed if their memory has no [Memory.Identity](#memoryserver.Memory).

<a name="memoryserver.Server.ServeConnection"></a>
#### func (\*Server) ServeConnection

```go
func (s *Server) ServeConnection(ctx context.Context, connection *net.UnixConn) error
```

ServeConnection provides the VM at the other end with its memory, and closes the connection. It returns nil after the VM has received all of its memory or has ended, or when the context has ended and the VM connects to the next server.

<a name="memoryserver.VM"></a>
### type VM

VM describes a VM that requests its memory. The values come from the VM process, which is untrusted. Check them before you use them, for example in a path.

```go
type VM struct {
    // Snapshot is the ID of the snapshot, which is in the first line of its file
    // "state".
    Snapshot string
    // MemoryBytes is the memory size of the guest.
    MemoryBytes int64
}
```


## Package diskserver

```go
import "github.com/konradasb/kiln/sdk/go/diskserver"
```

Package diskserver implements a disk server for Kiln.

A VM can start before the image of its disk is on the host. Kiln then requests each piece of the image from a disk server when the guest first reads it. This package implements such a server, independently of the storage of the image, which can be object storage, a registry or another host. The caller provides a function that fetches a piece:

```go
image, err := diskserver.NewImage(cache, diskserver.Source{
	Size:      manifest.DiskBytes,
	PieceSize: 1 << 20,
	Fetch: func(ctx context.Context, index int) ([]byte, error) {
		return store.Get(ctx, manifest.Chunks[index])
	},
})
if err != nil {
	return err
}
server := diskserver.Server{
	Open: func(ctx context.Context, name string) (*diskserver.Image, error) {
		return image, nil
	},
}
listener, err := diskserver.Listen("/run/disks.sock")
if err != nil {
	return err
}
return server.Serve(ctx, listener)
```

The Path of a kiln.Disk is then the path of the socket, and its Server contains the name of the image.

All VMs with the same [Image](#diskserver.Image) share its cache file, so each piece is fetched once per host. The pieces that a guest waits for have priority over those to prefetch.

If a piece cannot be fetched, the guest gets an I/O error for the read, and the next read of the piece fetches it again. Fetch should therefore retry as long as success is possible within the time limit of the disk.

A server can be restarted while VMs run. They connect to the new server, which must use the same cache file.

If the host loses writes to the cache file, for example because its file system is full, the server ends all connections with this image, and refuses new ones. Stop the VMs, and remove the file.

VM processes are untrusted, because a guest may have taken one over. The package therefore limits what a VM process can do to the server and to other VMs:

  - An invalid message ends the connection.
  - The server processes no further messages of a VM that does not read the answers.
  - A process can have at most 256 connections by default, so it cannot use up the open files of the server.
  - The VMs of an image take turns, so a VM that requests the whole disk does not delay the reads of the others.
  - A VM receives the cache file for reading only. This is not effective if the VM process has permission to open the file for writing. Run it as another user, for example in a jail.

The caller has to do the rest:

  - Create one socket for each VM if a VM must not read the content of others. A process that can connect to a socket can request every image that Open returns, and Open does not know which VM asks. Several servers can share an [Image](#diskserver.Image).
  - Limit the number of processes of a forkable VM. The limit of connections applies to each process, and does not apply to one that is not visible in the PID namespace of the server.

A panic in Fetch fails the piece, and a panic in another function of the caller ends the connection that it belongs to. Both are logged.

The file docs/disk-server-protocol.md in the repository of Kiln describes the protocol.

### Index of package diskserver

- [`Listen`](#diskserver.Listen)
- [`Image`](#diskserver.Image): [`NewImage`](#diskserver.NewImage)
- [`Server`](#diskserver.Server): [`.Serve`](#diskserver.Server.Serve), [`.ServeConnection`](#diskserver.Server.ServeConnection)
- [`Source`](#diskserver.Source)

<a name="diskserver.Listen"></a>
### func Listen

```go
func Listen(path string) (*net.UnixListener, error)
```

Listen creates a socket for connections from Kiln. A process that can replace the socket controls the disks of the guests, so other users must not have write access to its directory.

The path must not exist. A server that was killed leaves its socket there. Remove it before the next call, but only if no other server uses it.

<a name="diskserver.Image"></a>
### type Image

Image is a disk image whose pieces are fetched into a cache file when a guest first reads them. Several VMs can use an image concurrently.

```go
type Image struct {
    // contains filtered or unexported fields
}
```

<a name="diskserver.NewImage"></a>
#### func NewImage

```go
func NewImage(cache *os.File, source Source) (*Image, error)
```

NewImage returns an image with this cache file, which must be open for reading and writing. An empty file is extended to the size of the disk, without the use of disk space. The file must stay open while a VM uses the image. No other Image can use it at the same time.

The VMs can only read the file. NewImage therefore removes the write permissions of the group and of other users, if there are any. On Linux, it requires /proc.

<a name="diskserver.Server"></a>
### type Server

Server provides VMs with their disks.

```go
type Server struct {
    // Open returns the image with a name, which is in the field Server.Image of
    // the disk. The name comes from the VM process, so check it before you use it in
    // a path. VMs that share a cache file must get the same Image. An error prevents
    // the start of the VM, which reports it. The context ends when the VM ends.
    Open func(ctx context.Context, name string) (*Image, error)
    // ConnectionsPerProcess is the maximum number of concurrent connections of a
    // process. [Server.Serve] refuses further ones, so that one VM process cannot
    // use up the open files of the server. Zero means 256.
    //
    // A VM has one connection for each disk, and one for each layer of a disk until
    // the layer is complete. If the disk was added to a running VM, the program that
    // added it opens the first connection, and one helper process opens all later
    // ones of the VM and its forks. Increase the number if you need more.
    ConnectionsPerProcess int
    // Log receives the errors of [Server.Serve], and the panics of [Source.Fetch].
    // Nil means [slog.Default].
    Log *slog.Logger
}
```

<a name="diskserver.Server.Serve"></a>
#### func (\*Server) Serve

```go
func (s *Server) Serve(ctx context.Context, listener *net.UnixListener) error
```

Serve provides all connecting VMs with their disks until the context ends. It then closes the listener, and returns after all connections have ended. The VMs continue to run, and connect to the next server on the same path.

<a name="diskserver.Server.ServeConnection"></a>
#### func (\*Server) ServeConnection

```go
func (s *Server) ServeConnection(ctx context.Context, connection *net.UnixConn) error
```

ServeConnection provides the VM at the other end with a disk, and closes the connection. It returns nil after the VM or the context has ended.

<a name="diskserver.Source"></a>
### type Source

Source describes the content of an image, and how to fetch it. The image consists of pieces of equal size.

```go
type Source struct {
    // Size is the size of the disk in bytes, a multiple of 512.
    Size int64
    // PieceSize is the size of each piece except the last, which can be shorter.
    // It must be a power of two from 4 KiB to 16 MiB. A guest waits for whole
    // pieces.
    PieceSize int64
    // Fetch returns the content of the piece with this index, starting with 0. It
    // is called from several goroutines concurrently, but never concurrently for
    // the same piece. Its context ends when no VM uses the image anymore.
    Fetch func(ctx context.Context, index int) ([]byte, error)
    // Parallel is the maximum number of concurrent fetches. Zero means 16. At most
    // half of them are used to prefetch.
    Parallel int
    // IsReady returns whether the cache file already contains a piece. This
    // includes pieces of zeros, for which the file can have a hole. IsReady is
    // called once for each piece, and can be nil.
    //
    // A guest reads a wrong answer as zeros or as old data. Fetch returns before the
    // piece is written, so its calls do not prove that the file contains the piece.
    // After a crash of the host, the file can also lack pieces that were written.
    // Compare the content with a checksum, for example.
    IsReady func(index int) bool
    // Ahead contains the pieces to prefetch, in descending order of priority. They
    // are fetched while a VM uses the image. Ahead can be empty.
    Ahead []int
    // ReadAhead is the number of pieces to prefetch after each range that a guest
    // waits for.
    ReadAhead int
    // Waited is called when a guest waits for a piece, at most once for each piece
    // and never concurrently. It must return immediately, and can be nil. It is
    // not called for pieces that were prefetched in time. The best Ahead for this
    // image on another host consists of this Ahead followed by the pieces passed
    // to Waited.
    Waited func(index int)
}
```

