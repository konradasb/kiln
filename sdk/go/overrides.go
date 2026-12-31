package kiln

// Overrides contains the settings of a restored VM that differ from those of
// the saved VM. It has only the fields of a [Spec] that can change without the
// guest noticing. Missing fields stay unchanged.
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
	IO IO `json:"io,omitzero"`

	// RateLimits contains shared rate limits, by name. They are added to those of
	// the saved VM, and replace those with the same name.
	RateLimits map[string]RateLimit `json:"rate_limits,omitempty"`

	// Metadata replaces the document that the guest can read about itself. Nil
	// leaves it unchanged.
	Metadata map[string]any `json:"metadata,omitzero"`
}

// BootOverrides contains the files for the next boot of a VM.
type BootOverrides struct {
	// Kernel is the path of the kernel.
	Kernel string `json:"kernel,omitempty"`

	// Firmware is the path of the UEFI firmware.
	Firmware string `json:"firmware,omitempty"`

	// Initramfs is the path of the initial RAM filesystem.
	Initramfs string `json:"initramfs,omitempty"`
}

// MemoryOverrides contains the memory settings of a restored VM.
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

// DiskOverrides contains the host side of a disk.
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

// ShareOverrides contains the host side of a shared directory.
type ShareOverrides struct {
	// Path is the directory on the host. The files that the guest has open must
	// exist there under the same names.
	Path string `json:"path,omitempty"`
}

// VhostUserOverrides contains the host side of a vhost-user device.
type VhostUserOverrides struct {
	// Socket is the path of the Unix socket on which the back end listens. The back
	// end must provide the same device as at the time of the snapshot.
	Socket string `json:"socket,omitempty"`
}

// PmemOverrides contains the host side of a pmem device.
type PmemOverrides struct {
	// Path is the path of the image or block device. Its size and contents must be
	// the same as at the time of the snapshot.
	Path string `json:"path,omitempty"`

	// RateLimit is the rate limit for syncs of the image. An empty limit removes it.
	RateLimit *RateLimit `json:"rate_limit,omitempty"`
}

// NetworkOverrides contains the host side of a network card.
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

// VsockOverrides contains the host side of the vsock device.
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

// LifecycleOverrides contains the lifecycle settings of a restored VM.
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
