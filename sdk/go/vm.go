package kiln

import (
	"net/netip"
	"slices"
)

// VM is the state of a VM at the time of the response.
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

// State is the lifecycle state of a VM.
type State string

// The lifecycle states of a VM.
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

// VMMemory is the state of the memory of a VM.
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

// VMCPU is the state of the vCPUs of a VM.
type VMCPU struct {
	// Count is the number of vCPUs that the guest may use. It exceeds that in the
	// [Spec] until the guest has released the other vCPUs.
	Count int `json:"count"`
}

// VMDeadline is the state of the deadline of a VM.
type VMDeadline struct {
	// TimeLeftMS is the remaining time in milliseconds. If it is zero, the
	// deadline has passed, and the VM cannot run until a client extends or removes
	// the deadline.
	TimeLeftMS int64 `json:"time_left_ms"`
}

// VMDisk is the state of a disk of a VM.
type VMDisk struct {
	// Size is the current size of the disk.
	Size ByteSize `json:"size"`
}

// MemoryState is the state of the memory restore of a VM.
type MemoryState string

// The states of the memory restore.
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

// StopReason is the reason for the stop of a VM.
type StopReason string

// The reasons of a stop.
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

// Stop describes the stop of a VM.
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

// HostProcess is a process on the host.
type HostProcess struct {
	// ID is the process ID.
	ID int `json:"id"`
}

// Version describes a version of Kiln and its features on this host.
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

// SnapshotFormats contains the supported versions of the snapshot format.
type SnapshotFormats struct {
	// Writes is the version that Kiln writes.
	Writes int `json:"writes"`

	// Reads contains the versions that Kiln can read.
	Reads []int `json:"reads"`
}

// Has returns whether VMs can use a feature. Prefer it to a comparison of
// versions, because the features also depend on the host.
func (v *Version) Has(feature Feature) bool {
	return slices.Contains(v.Features, feature)
}

// Feature is the name of a feature that depends on the version of Kiln or on
// the host. The meaning of a name never changes.
type Feature string

// The features that this version of the package knows. docs/INTERFACE.md in the
// repository of Kiln describes their requirements.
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
