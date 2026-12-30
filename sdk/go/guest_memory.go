package kiln

import (
	"context"
	"fmt"
	"net/http"
)

// Balloon is a virtio-balloon device, which returns guest memory to the host.
// An empty Balloon enables free page reporting and has a size of zero.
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

// BalloonOverrides contains the new settings of a balloon.
type BalloonOverrides struct {
	// Size is the target size of the balloon.
	Size *ByteSize `json:"size,omitempty"`
}

// CPUUpdate contains the new settings of the vCPUs of a VM.
type CPUUpdate struct {
	// Count is the requested number of vCPUs, from 1 up to [CPU.Max]. The guest can
	// use additional vCPUs at once, and releases vCPUs asynchronously.
	// [VMCPU.Count] is the current number.
	Count *int `json:"count,omitempty"`
}

// MemoryUpdate contains the new settings of the memory of a VM.
type MemoryUpdate struct {
	// Size is the requested memory size, from the boot size up to [Memory.Max].
	// The guest changes its size asynchronously, and keeps memory that it cannot
	// free. [VMMemory.Size] is the current size.
	Size *ByteSize `json:"size,omitempty"`
}

// DiskUpdate contains the new settings of a disk.
type DiskUpdate struct {
	// Size is the new size, a multiple of 512 bytes. A disk with an overlay can
	// only grow. Without an overlay, Kiln extends a smaller file if the disk is
	// writable, and any other backing store must already have this size.
	Size *ByteSize `json:"size,omitempty"`

	// RateLimit limits the reads and writes of the guest. A limit without any
	// field removes the limit.
	RateLimit *RateLimit `json:"rate_limit,omitempty"`
}

// PmemUpdate contains the new settings of a pmem device.
type PmemUpdate struct {
	// RateLimit limits the syncs of the image, with Operations and
	// OperationsBurst only. A limit without any field removes the limit.
	RateLimit *RateLimit `json:"rate_limit,omitempty"`
}

// SerialUpdate contains the new settings of the console.
type SerialUpdate struct {
	// RateLimit limits the output of the guest. A limit without any field removes
	// the limit.
	RateLimit *RateLimit `json:"rate_limit,omitempty"`
}

// LifecycleUpdate contains the new reactions to lifecycle events.
type LifecycleUpdate struct {
	// Deadline is the new deadline, which counts from now. A deadline without any
	// field removes it. The VM can be in any state. A VM that was paused at its
	// deadline stays paused until a client resumes it.
	Deadline *Deadline `json:"deadline,omitempty"`
}

// Update contains the settings of a VM to change. Missing settings stay
// unchanged. Only the deadline of a stopped VM can change.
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

// NetworkUpdate contains the new settings of a network card.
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

// BalloonStatus is the current state of a balloon.
type BalloonStatus struct {
	// Size is the target size, as in the [Spec].
	Size ByteSize `json:"size"`

	// ActualSize is the size that the guest reports.
	ActualSize ByteSize `json:"actual_size"`

	// Guest contains the memory statistics of the guest. It is nil if the guest is
	// not running or did not respond in time.
	Guest *GuestMemoryUse `json:"guest,omitempty"`
}

// GuestMemoryUse contains the memory statistics that a guest reports. They are
// not trustworthy. Missing statistics are nil.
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

// Update changes the settings of a VM, and returns the VM. Later snapshots
// contain the changes, and they persist across reboots of the guest. Only the
// deadline of a stopped VM can change.
func (c *Client) Update(ctx context.Context, name string, update Update) (*VM, error) {
	return do[VM](ctx, c, request{method: http.MethodPatch, path: vmPath(name), body: update})
}

// ResizeDisk changes the size of a disk with [Client.Update], and notifies the
// guest. The guest sees the new size immediately. Its file system must be
// resized separately, for example with resize2fs.
func (c *Client) ResizeDisk(ctx context.Context, name, disk string, size ByteSize) error {
	_, err := c.Update(ctx, name, Update{Disks: map[string]DiskUpdate{disk: {Size: &size}}})
	return err
}

// AllowOnly restricts the destinations of the network card with this ID to an
// allowlist, as in [Network]. Without destinations, everything is blocked. Kiln
// must have created the network. The allowlist applies to all frames that the
// guest sends after AllowOnly has returned.
func (c *Client) AllowOnly(ctx context.Context, name, network string, reach ...string) error {
	if reach == nil {
		reach = []string{}
	}
	_, err := c.Update(ctx, name, Update{Networks: map[string]NetworkUpdate{network: {Reach: reach}}})
	return err
}

// ResizeMemory requests a memory size with [Client.Update], and waits until the
// guest has reached it. A guest receives memory within milliseconds, but may
// take long to release it, or never release memory that it cannot free. The
// context should therefore have a deadline. The request stays in effect after
// the deadline.
func (c *Client) ResizeMemory(ctx context.Context, name string, size ByteSize) error {
	update := Update{Memory: &MemoryUpdate{Size: &size}}
	return c.updateUntil(ctx, name, update, EventMemoryResized, func(vm *VM) bool {
		return vm.Memory != nil && vm.Memory.Size == size
	})
}

// ResizeVCPUs requests a number of vCPUs with [Client.Update], and waits until
// the guest has it. A guest may use additional vCPUs at once, but the kernel of
// a Linux guest does not schedule programs on them before they are online. The
// guest agent brings them online. A guest may take long to release vCPUs, or
// never release them. The context should therefore have a deadline. The request
// stays in effect after the deadline.
func (c *Client) ResizeVCPUs(ctx context.Context, name string, count int) error {
	update := Update{CPU: &CPUUpdate{Count: &count}}
	return c.updateUntil(ctx, name, update, EventVCPUsResized, func(vm *VM) bool {
		return vm.CPU != nil && vm.CPU.Count == count
	})
}

// updateUntil changes the settings of a VM, and waits until isDone returns true
// for the VM. The guest reports each completed change with an event of the type
// resized.
func (c *Client) updateUntil(
	ctx context.Context, name string, update Update, resized EventType, isDone func(*VM) bool,
) error {
	vm, err := c.Update(ctx, name, update)
	if err != nil {
		return err
	}
	if isDone(vm) {
		return nil
	}
	for event, err := range c.Events(ctx, name, 0) {
		if err != nil {
			return err
		}
		// The event may also be among those that were skipped.
		if event.Type != resized && event.Type != EventStopped && event.Type != EventMissed {
			continue
		}
		// The event may belong to an earlier request.
		vm, err := c.VM(ctx, name)
		if err != nil {
			return err
		}
		if isDone(vm) {
			return nil
		}
		if vm.State == StateStopped {
			return fmt.Errorf("%w: the VM has stopped", ErrInterrupted)
		}
	}
	return fmt.Errorf("%w: the VM no longer exists", ErrInterrupted)
}

// ReclaimMemory reclaims all free memory of a guest, for example before a
// snapshot or a fork. It returns the amount of host memory that was freed, which
// is zero if the driver of the guest has no free page hinting. The guest must be
// running and have a balloon.
func (c *Client) ReclaimMemory(ctx context.Context, name string) (ByteSize, error) {
	path := vmPath(name, "balloon", "reclaim")
	reclaimed, err := do[reclaimedMemory](ctx, c, request{method: http.MethodPost, path: path})
	if err != nil {
		return 0, err
	}
	return reclaimed.Size, nil
}

// reclaimedMemory is the result of reclaiming the free memory of a guest.
type reclaimedMemory struct {
	// Size is the amount of host memory that was freed. It excludes free memory
	// that the guest has never used.
	Size ByteSize `json:"size"`
}

// Balloon returns the current state of the balloon of a VM. Requesting the
// statistics of a running guest takes at most 100 ms.
func (c *Client) Balloon(ctx context.Context, name string) (*BalloonStatus, error) {
	return do[BalloonStatus](ctx, c, request{method: http.MethodGet, path: vmPath(name, "balloon")})
}
