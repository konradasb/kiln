package kiln

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"iter"
	"net/http"
	"strconv"
	"time"
)

// maxEventSize is the maximum length of a line in the event stream.
const maxEventSize = 1 << 20

// EventType is the type of an event of a VM.
type EventType string

// The types of events. Newer versions of Kiln may have others.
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

// Event is an event of a VM.
type Event struct {
	// ID is the number of the event. Numbers are ascending.
	ID uint64 `json:"id"`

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

// Events returns the past events of a VM, followed by new ones as they occur.
// It skips all events up to the number after.
//
//	for event, err := range client.Events(ctx, "web", 0) {
//		if err != nil {
//			return err
//		}
//		fmt.Println(event.Time, event.Type)
//	}
//
// The sequence ends when the VM is deleted, when its process has ended, or with
// an error.
func (c *Client) Events(ctx context.Context, name string, after uint64) iter.Seq2[Event, error] {
	return func(yield func(Event, error) bool) {
		header := http.Header{}
		if after > 0 {
			header.Set("Last-Event-ID", strconv.FormatUint(after, 10))
		}
		path := vmPath(name, "events")
		response, err := c.send(ctx, request{method: http.MethodGet, path: path, header: header})
		if err != nil {
			yield(Event{}, err)
			return
		}
		defer response.Body.Close()
		lines := bufio.NewScanner(response.Body)
		lines.Buffer(nil, maxEventSize)
		lines.Split(completeLines)
		for lines.Scan() {
			// The document also contains the number. All other lines are irrelevant.
			document, isData := bytes.CutPrefix(lines.Bytes(), []byte("data:"))
			if !isData {
				continue
			}
			var event Event
			if err := json.Unmarshal(document, &event); err != nil {
				yield(Event{}, fmt.Errorf("%w: %w", ErrInvalidResponse, err))
				return
			}
			if !yield(event, nil) {
				return
			}
		}
		switch err := lines.Err(); {
		case ctx.Err() != nil:
			yield(Event{}, context.Cause(ctx))
		case errors.Is(err, bufio.ErrTooLong):
			yield(Event{}, fmt.Errorf("%w: %w", ErrInvalidResponse, err))
		case err != nil:
			yield(Event{}, fmt.Errorf("%w: %w", ErrInterrupted, err))
		}
	}
}

// completeLines is like [bufio.ScanLines], but omits a line without an end. The
// process of the VM has ended while it sent this line.
func completeLines(data []byte, isEnd bool) (int, []byte, error) {
	if isEnd && !bytes.ContainsRune(data, '\n') {
		return len(data), nil, nil
	}
	return bufio.ScanLines(data, isEnd)
}

// Wait waits until a VM has stopped, and returns the reason. It returns
// immediately if the VM has already stopped.
func (c *Client) Wait(ctx context.Context, name string) (*Stop, error) {
	for event, err := range c.Events(ctx, name, 0) {
		if err != nil {
			return nil, err
		}
		if event.Type != EventStopped && event.Type != EventMissed {
			continue
		}
		// The VM may have been started again since then.
		vm, err := c.VM(ctx, name)
		if errors.Is(err, ErrInterrupted) {
			// The process may have ended after the kernel accepted the connection. If so,
			// the second request cannot connect. For a remote VM, it can be interrupted
			// too, because the gateway accepts connections without the process.
			vm, err = c.VM(ctx, name)
		}
		hasEnded := errors.Is(err, ErrNotConnected) || errors.Is(err, ErrInterrupted)
		if hasEnded && event.Stop != nil {
			// With OnStopExit, the process ends too.
			return event.Stop, nil
		}
		if err != nil {
			return nil, err
		}
		if vm.State == StateStopped && vm.Stop != nil {
			return vm.Stop, nil
		}
	}
	return nil, fmt.Errorf("%w: the VM no longer exists", ErrInterrupted)
}
