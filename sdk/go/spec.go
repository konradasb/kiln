package kiln

// Spec describes a VM. Missing fields have the defaults of Kiln, and the spec
// of an existing VM contains all of them. All paths are absolute.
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
	IO IO `json:"io,omitzero"`

	// RateLimits contains rate limits that several devices share, by name. Devices
	// refer to them with RateLimitGroup.
	RateLimits map[string]RateLimit `json:"rate_limits,omitempty"`

	// Metadata is the document that the guest can read about itself over HTTP at
	// 169.254.169.254. It can be any JSON value of at most 64 KiB. It can also be
	// empty and be set later while the VM runs. If it is nil, there is no metadata
	// service.
	Metadata map[string]any `json:"metadata,omitzero"`
}

// Boot contains the boot settings of a VM.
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

// CPU contains the vCPU settings of a VM.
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

// Memory contains the memory settings of a VM.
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

// HugePages are the pages of the host that contain guest memory.
type HugePages string

// The kinds of pages.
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

// Step returns the granularity of changes of the memory size of a running VM.
// It is 2 MiB for a Max of up to 1 GiB, and larger above that, for example 8
// MiB for 4 GiB. It depends only on Max.
func (m Memory) Step() ByteSize {
	const smallest, mostSteps = 2 * MiB, 512
	step := smallest
	for step < m.Max/mostSteps || step == m.Max/mostSteps && m.Max%mostSteps > 0 {
		step *= 2
	}
	return step
}

// DiskFormat is the format of a disk image.
type DiskFormat string

// The formats of disk images.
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

// Disk is a disk of a VM.
type Disk struct {
	// ID is the ID of the disk. The default for the first disk is "disk0".
	ID string `json:"id,omitempty"`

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

// DiskServer describes a disk image that a disk server fetches on demand.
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

// LayerServer describes a disk server that provides the files of layers on
// demand. The VM connects to it once for each layer.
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

// OnDiskTimeout is the action if a read exceeds the timeout of a disk server.
type OnDiskTimeout string

// The actions if a read exceeds the timeout of a disk server.
const (
	// DiskTimeoutFail lets the read fail with an I/O error, which is the default.
	// Many file systems become read-only in this case.
	DiskTimeoutFail OnDiskTimeout = "fail"

	// DiskTimeoutStop stops the VM. The guest never sees an error.
	DiskTimeoutStop OnDiskTimeout = "stop"
)

// hasOverlay returns whether an overlay receives the writes of the guest.
func (d Disk) hasOverlay() bool {
	return d.Overlay != "" || d.TemporaryOverlay != ""
}

// NetworkBackend is the kind of network that a network card is connected to.
type NetworkBackend string

// The kinds of networks.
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

// Network is a network card of a VM.
type Network struct {
	// ID is the ID of the network card. The default for the first card is "net0".
	ID string `json:"id,omitempty"`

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

// Share is a host directory that the guest can mount with virtio-fs.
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

// VhostUser is a virtio device that another process implements, the back end.
// Kiln connects to it over the vhost-user protocol. The back end has access to
// the whole memory of the guest.
type VhostUser struct {
	// ID is the ID of the device. The default for the first device is "vhost0".
	ID string `json:"id,omitempty"`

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

// VhostUserType is the type of a virtio device that another process implements.
type VhostUserType string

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

// HostDevice is a PCI device of the host that the guest uses with its own
// driver, such as an NVMe disk, a network card or a virtual function of one. The
// device must be bound to vfio-pci, and belongs to the VM as long as the VM
// exists.
type HostDevice struct {
	// ID is the ID of the device. The default for the first device is "host0".
	ID string `json:"id,omitempty"`

	// Address is the PCI address on the host, such as "0000:01:00.0". The command
	// "lspci -D" lists the addresses.
	Address string `json:"address"`
}

// Pmem is an image file or block device that the guest accesses as persistent
// memory, without a copy in its own page cache if it mounts the file system with
// "dax".
type Pmem struct {
	// ID is the ID of the device. The default for the first device is "pmem0".
	ID string `json:"id,omitempty"`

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

// Vsock is the vsock device of a VM.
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

// SerialOutput is the destination of the output of a serial port.
type SerialOutput string

// The destinations of the output of a serial port.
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

// Serial is the serial port of a VM.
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

// OnStop is the action of the process of a VM when the VM has stopped.
type OnStop string

// The actions when a VM has stopped.
const (
	// OnStopStay keeps the process running until the VM is deleted, so that
	// clients can read the reason for the stop. It is the default for a VM that a
	// client created.
	OnStopStay OnStop = "stay"

	// OnStopExit ends the process. Its exit code indicates the reason for the stop.
	OnStopExit OnStop = "exit"
)

// OnReboot is the action when the guest reboots.
type OnReboot string

// The actions when a guest reboots.
const (
	// OnRebootStop stops the VM, which is the default. A kernel panic also reboots
	// the guest, unless the kernel is configured otherwise.
	OnRebootStop OnReboot = "stop"

	// OnRebootRestart reboots the guest in the same VM.
	OnRebootRestart OnReboot = "restart"
)

// OnPanic is the action when the guest kernel panics.
type OnPanic string

// The actions when a guest kernel panics.
const (
	// OnPanicContinue lets the guest continue, which is the default. Its kernel
	// can save a crash dump, and then reboots or halts. The VM of a halted guest
	// keeps running.
	OnPanicContinue OnPanic = "continue"

	// OnPanicStop stops the VM at once.
	OnPanicStop OnPanic = "stop"
)

// Lifecycle contains the actions for a stop, a reboot, a panic and a shutdown of
// a VM.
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

// Deadline is a time limit that a client must extend before it passes. A deadline
// without any field has no effect, and removes an existing one.
type Deadline struct {
	// AfterMS is the time until the deadline, in milliseconds. It counts from the
	// creation of the VM in its process, or from the last change of the deadline,
	// and includes the time during which the host is suspended.
	AfterMS int64 `json:"after_ms,omitempty"`

	// Action is what happens when the deadline passes.
	Action DeadlineAction `json:"action,omitempty"`
}

// DeadlineAction is what happens to a VM whose deadline passes. In both cases,
// the VM cannot run again until a client extends or removes the deadline.
type DeadlineAction string

// The actions of a deadline.
const (
	// DeadlinePause pauses the VM.
	DeadlinePause DeadlineAction = "pause"

	// DeadlineStop kills the VM.
	DeadlineStop DeadlineAction = "stop"
)

// IO contains the I/O settings of a VM.
type IO struct {
	// Workers is the number of threads that serve the device queues. The default
	// is one.
	Workers int `json:"workers,omitempty"`
}

// RateLimit limits the I/O of a device or a group of devices. Excess I/O is
// delayed. A RateLimit without any field is no limit.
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
