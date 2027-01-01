package kiln

import (
	"context"
	"errors"
	"fmt"
	"io/fs"
	"net/http"
	"net/netip"
	"os"
	"path/filepath"
	"slices"
	"syscall"
)

// kindShares is the kind of shared directories in the paths of the API.
const kindShares = "shares"

// The documents of the requests to add a device.
type (
	addDisk struct {
		Disk            Disk          `json:"disk"`
		Image           passedFile    `json:"image"`
		ServerDirectory *passedFile   `json:"server_directory,omitempty"`
		Overlay         *overlayFiles `json:"overlay,omitempty"`
	}
	overlayFiles struct {
		Writable passedFile `json:"writable"`
		Readable passedFile `json:"readable"`
	}
	addNetwork struct {
		Network     Network      `json:"network"`
		Device      passedFile   `json:"device"`
		OtherQueues []passedFile `json:"other_queues,omitempty"`
		MTU         int          `json:"mtu"`
		Rules       *passedFile  `json:"rules,omitempty"`
		Address     netip.Addr   `json:"address,omitzero"`
		Vhost       []passedFile `json:"vhost,omitempty"`
	}
	addShare struct {
		Share     Share      `json:"share"`
		Directory passedFile `json:"directory"`
	}
	addVhostUser struct {
		VhostUser  VhostUser  `json:"vhost_user"`
		Connection passedFile `json:"connection"`
		Directory  passedFile `json:"directory"`
	}
	addPmem struct {
		Pmem  Pmem       `json:"pmem"`
		Image passedFile `json:"image"`
	}
	addHostDevice struct {
		HostDevice HostDevice `json:"host_device"`
		Device     passedFile `json:"device"`
		Memory     passedFile `json:"memory"`
		Group      *int       `json:"group,omitempty"`
	}
	useMergedLayer struct {
		Count int        `json:"count"`
		Path  string     `json:"path"`
		Layer passedFile `json:"layer"`
	}
	mergeUnlistedLayers struct {
		File passedFile `json:"file"`
	}
)

// LayerCounts has the numbers of the layers of a disk at the start of a merge.
type LayerCounts struct {
	// Listed is the number of layers in the spec of the disk. They are below the
	// merged layer.
	Listed int `json:"listed"`
	// Unlisted is the number of layers in the file.
	Unlisted int `json:"unlisted"`
}

// AddDisk adds a disk to a running VM, and returns the VM. The guest detects the
// disk without a rescan. The spec of the VM requires [Lifecycle.Hotplug].
//
//	vm, err := client.AddDisk(ctx, "web", kiln.Disk{ID: "data", Path: "/images/data.img"})
//
// AddDisk opens the image, and creates the overlay if it does not exist. If the
// disk has a disk server, AddDisk connects to it, and waits for its answer. A
// disk without an ID gets the first free one, such as "disk1". If AddDisk fails,
// the VM is unchanged, unless the error is [ErrInterrupted] or that of the
// context.
func (c *Client) AddDisk(ctx context.Context, name string, disk Disk) (*VM, error) {
	if c.remote != nil {
		return nil, errFilesNotSent
	}
	if disk.ID == "" {
		id, err := c.freeID(ctx, name, "disk")
		if err != nil {
			return nil, err
		}
		disk.ID = id
	}
	if err := makeAbsolute(&disk.Path, &disk.Overlay, &disk.TemporaryOverlay); err != nil {
		return nil, fmt.Errorf("kiln: disk %s: %w", disk.ID, err)
	}
	if disk.Overlay == "" {
		vm, _, err := c.addDisk(ctx, name, disk)
		return vm, err
	}
	use := beginOverlayUse(disk.Overlay)
	vm, state, err := c.addDisk(ctx, name, disk)
	if failure := use.end(state); failure != nil {
		err = errors.Join(err, failure)
	}
	return vm, err
}

// addDisk adds a disk with an ID and absolute paths. It also returns what it did
// with the overlay.
func (c *Client) addDisk(ctx context.Context, name string, disk Disk) (*VM, overlayState, error) {
	var making resources
	defer making.closeFiles()
	body, err := making.disk(ctx, disk)
	state := overlayState{isNew: len(making.paths) > 0}
	if err != nil {
		err = fmt.Errorf("kiln: disk %s: %w", disk.ID, err)
		if disk.TemporaryOverlay != "" {
			err = errors.Join(err, making.remove())
		}
		return nil, state, err
	}
	vm, err := do[VM](ctx, c, request{
		method: http.MethodPut, path: vmPath(name, "disks", disk.ID), body: body, files: making.passed,
	})
	if err != nil {
		if disk.Overlay != "" {
			// An unknown VM uses the overlay only if the file has content.
			used, _ := overlaysInUse(ctx, c, name, []string{disk.Overlay})
			state.isUsed = used[disk.Overlay]
		}
		return nil, state, err
	}
	state.isUsed = true
	return vm, state, nil
}

// UseMergedLayer replaces the lowest count layers of the disk with this ID with
// the merged layer in a file, and returns the VM. The content of the disk stays
// the same. The spec of the VM requires [Lifecycle.Forkable], and the guest is
// paused during the replacement.
//
// The command "kiln disk merge" creates such a file from the lowest layers in
// the spec, also while the VM is running. The file can also contain the layers of
// [Client.MergeUnlistedLayers].
func (c *Client) UseMergedLayer(
	ctx context.Context, name, disk string, count int, merged string,
) (*VM, error) {
	if c.remote != nil {
		return nil, errFilesNotSent
	}
	path, err := filepath.Abs(merged)
	if err != nil {
		return nil, fmt.Errorf("kiln: cannot open the merged layer: %w", err)
	}
	vm, err := c.VM(ctx, name)
	if err != nil {
		return nil, err
	}
	flags := 0
	for _, current := range vm.Spec.Disks {
		if current.ID == disk {
			flags = current.openFlags()
		}
	}
	file, err := os.OpenFile(path, os.O_RDONLY|flags, 0)
	if err != nil {
		return nil, fmt.Errorf("kiln: cannot open the merged layer: %w", err)
	}
	defer file.Close()
	var passed passedFiles
	body := useMergedLayer{Count: count, Path: path, Layer: passed.add(file)}
	return do[VM](ctx, c, request{
		method: http.MethodPut, path: vmPath(name, "disks", disk, "merged-layer"), body: body,
		files: passed,
	})
}

// MergeUnlistedLayers merges the layers of a disk that its spec does not contain
// into a new file, and returns the numbers of the layers. They are former
// temporary overlays, which have no path, or come from a snapshot below a
// temporary overlay. The spec of the VM requires [Lifecycle.Forkable]. The guest
// is paused briefly at the start, and runs during the merge.
//
// If the spec contains no layers, [Client.UseMergedLayer] can replace the layers
// with this file. Otherwise, merge the file with the layers in the spec first.
// The command "kiln disk merge --vm" performs all steps.
//
// Only the current user can read the file. No file remains after an error, or if
// the disk has no such layers.
func (c *Client) MergeUnlistedLayers(
	ctx context.Context, name, disk, merged string,
) (*LayerCounts, error) {
	if c.remote != nil {
		return nil, errFilesNotSent
	}
	file, err := os.OpenFile(merged, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0o600)
	if err != nil {
		return nil, fmt.Errorf("kiln: cannot create the merged layer: %w", err)
	}
	defer file.Close()
	var passed passedFiles
	body := mergeUnlistedLayers{File: passed.add(file)}
	counts, err := do[LayerCounts](ctx, c, request{
		method: http.MethodPost, path: vmPath(name, "disks", disk, "unlisted-layers"), body: body,
		files: passed,
	})
	if err != nil || counts.Unlisted == 0 {
		err = errors.Join(err, os.Remove(merged))
	}
	if err != nil {
		return nil, err
	}
	return counts, nil
}

// AddNetwork adds a network card to a running VM, and returns the VM. The guest
// detects the card without a rescan, but has to configure its address itself.
// The spec of the VM requires [Lifecycle.Hotplug].
//
// If backend is the zero value, AddNetwork opens the device in [Network.Tap], and
// /dev/vhost-net if the card has [Network.Vhost]. Otherwise it uses backend, as
// for a child of [Client.Fork]. [CreateNetworks] creates a network for a card
// with another backend. A card without an ID gets the first free one, such as
// "net1".
func (c *Client) AddNetwork(
	ctx context.Context, name string, card Network, backend ChildNetwork,
) (*VM, error) {
	if c.remote != nil {
		return nil, errFilesNotSent
	}
	if card.ID == "" {
		id, err := c.freeID(ctx, name, "net")
		if err != nil {
			return nil, err
		}
		card.ID = id
	}
	if backend.Device == nil && backend.Tap == "" {
		backend.Tap = card.Tap
	}
	if backend.Device == nil && backend.Tap == "" {
		return nil, fmt.Errorf("kiln: network card %s: no tap device: %w", card.ID, fs.ErrInvalid)
	}
	var making resources
	defer making.closeFiles()
	if backend.Device == nil {
		vhost, err := making.vhost(card)
		if err != nil {
			return nil, fmt.Errorf("kiln: network card %s: %w", card.ID, err)
		}
		backend.Vhost = vhost
	}
	files, err := making.network(card, backend)
	if err != nil {
		return nil, fmt.Errorf("kiln: network card %s: %w", card.ID, err)
	}
	body := addNetwork{
		Network: card, Device: files.Device, OtherQueues: files.OtherQueues,
		MTU: files.MTU, Rules: files.Rules, Address: files.Address, Vhost: files.Vhost,
	}
	return do[VM](ctx, c, request{
		method: http.MethodPut, path: vmPath(name, "networks", card.ID), body: body,
		files: making.passed,
	})
}

// AddShare adds a shared directory to a running VM, and returns the VM. The guest
// detects the device without a rescan, and has to mount the directory by its tag.
// The spec of the VM requires [Lifecycle.Hotplug]. A share without a tag gets the
// first free one, such as "share0".
func (c *Client) AddShare(ctx context.Context, name string, share Share) (*VM, error) {
	if c.remote != nil {
		return nil, errFilesNotSent
	}
	if share.Tag == "" {
		tag, err := c.freeID(ctx, name, "share")
		if err != nil {
			return nil, err
		}
		share.Tag = tag
	}
	path, err := filepath.Abs(share.Path)
	if err != nil {
		return nil, fmt.Errorf("kiln: shared directory %s: %w", share.Tag, err)
	}
	share.Path = path
	// The process that serves the directory lets the guest write only with
	// O_APPEND, which has no other effect on a directory.
	flags := os.O_RDONLY | syscall.O_DIRECTORY
	if !share.ReadOnly {
		flags |= os.O_APPEND
	}
	directory, err := os.OpenFile(path, flags, 0)
	if err != nil {
		return nil, fmt.Errorf("kiln: shared directory %s: %w", share.Tag, err)
	}
	defer directory.Close()
	var passed passedFiles
	body := addShare{Share: share, Directory: passed.add(directory)}
	return do[VM](ctx, c, request{
		method: http.MethodPut, path: vmPath(name, kindShares, share.Tag), body: body,
		files: passed,
	})
}

// AddVhostUser adds a device that another process implements to a running VM, and
// returns the VM. The guest detects the device without a rescan. The back end
// must already listen at the socket. The spec of the VM requires
// [Lifecycle.Hotplug] and [Memory.Shared]. A device without an ID gets the first
// free one, such as "vhost0".
func (c *Client) AddVhostUser(ctx context.Context, name string, device VhostUser) (*VM, error) {
	if c.remote != nil {
		return nil, errFilesNotSent
	}
	if device.ID == "" {
		id, err := c.freeID(ctx, name, "vhost")
		if err != nil {
			return nil, err
		}
		device.ID = id
	}
	socket, err := filepath.Abs(device.Socket)
	if err != nil {
		return nil, fmt.Errorf("kiln: vhost-user device %s: %w", device.ID, err)
	}
	device.Socket = socket
	connection, directory, err := connectToBackEnd(ctx, socket)
	if err != nil {
		return nil, fmt.Errorf("kiln: vhost-user device %s: %w", device.ID, err)
	}
	defer connection.Close()
	defer directory.Close()
	var passed passedFiles
	body := addVhostUser{VhostUser: device}
	body.Connection = passed.add(connection)
	body.Directory = passed.add(directory)
	return do[VM](ctx, c, request{
		method: http.MethodPut, path: vmPath(name, "vhost-user", device.ID), body: body,
		files: passed,
	})
}

// AddPmem adds a pmem device to a running VM, and returns the VM. The guest
// detects the device without a rescan, and has to mount its file system itself.
// The spec of the VM requires [Lifecycle.Hotplug]. A device without an ID gets
// the first free one, such as "pmem0".
func (c *Client) AddPmem(ctx context.Context, name string, device Pmem) (*VM, error) {
	if c.remote != nil {
		return nil, errFilesNotSent
	}
	if device.ID == "" {
		id, err := c.freeID(ctx, name, "pmem")
		if err != nil {
			return nil, err
		}
		device.ID = id
	}
	path, err := filepath.Abs(device.Path)
	if err != nil {
		return nil, fmt.Errorf("kiln: pmem device %s: %w", device.ID, err)
	}
	device.Path = path
	image, err := openImage(path, !device.ReadOnly, 0)
	if err != nil {
		return nil, fmt.Errorf("kiln: pmem device %s: %w", device.ID, err)
	}
	defer image.Close()
	var passed passedFiles
	body := addPmem{Pmem: device, Image: passed.add(image)}
	return do[VM](ctx, c, request{
		method: http.MethodPut, path: vmPath(name, "pmem", device.ID), body: body,
		files: passed,
	})
}

// AddHostDevice adds a PCI device of the host to a running VM, and returns the
// VM. The guest detects the device without a rescan. The device must be bound to
// vfio-pci, and the spec of the VM requires [Lifecycle.Hotplug].
//
// The first such device pins the whole memory of the guest, so the call takes
// longer for a larger VM. A device without an ID gets the first free one, such
// as "host0".
func (c *Client) AddHostDevice(ctx context.Context, name string, device HostDevice) (*VM, error) {
	if c.remote != nil {
		return nil, errFilesNotSent
	}
	if device.ID == "" {
		id, err := c.freeID(ctx, name, "host")
		if err != nil {
			return nil, err
		}
		device.ID = id
	}
	var making resources
	defer making.closeFiles()
	body, err := making.hostDevice(device)
	if err != nil {
		return nil, fmt.Errorf("kiln: %w", err)
	}
	return do[VM](ctx, c, request{
		method: http.MethodPut, path: vmPath(name, "host-devices", device.ID), body: body,
		files: making.passed,
	})
}

// RemoveDisk requests the guest to release a disk, and waits until it has done
// so. Unmount the file systems of the disk in the guest first.
//
// An idle guest releases a disk within milliseconds, but a guest that is still
// booting may miss the request. The context should therefore have a deadline.
// The request stays in effect after the deadline, and another call notifies the
// guest again.
//
// If the host could not write the last writes of the guest to the overlay of the
// disk, the error matches [ErrHostExhausted]. The guest has released the disk in
// this case.
func (c *Client) RemoveDisk(ctx context.Context, name, id string) error {
	return c.removeDevice(ctx, name, "disks", id)
}

// RemoveNetwork requests the guest to release a network card, and waits like
// [Client.RemoveDisk].
func (c *Client) RemoveNetwork(ctx context.Context, name, id string) error {
	return c.removeDevice(ctx, name, "networks", id)
}

// RemoveShare requests the guest to release the shared directory with this tag,
// and waits like [Client.RemoveDisk]. Unmount the directory in the guest first.
// The files on the host remain.
func (c *Client) RemoveShare(ctx context.Context, name, tag string) error {
	return c.removeDevice(ctx, name, kindShares, tag)
}

// RemoveVhostUser requests the guest to release a vhost-user device, and waits
// like [Client.RemoveDisk]. Kiln closes the connection to the back end after the
// removal.
func (c *Client) RemoveVhostUser(ctx context.Context, name, id string) error {
	return c.removeDevice(ctx, name, "vhost-user", id)
}

// RemovePmem requests the guest to release a pmem device, and waits like
// [Client.RemoveDisk]. Unmount its file system in the guest first. The image on
// the host remains.
func (c *Client) RemovePmem(ctx context.Context, name, id string) error {
	return c.removeDevice(ctx, name, "pmem", id)
}

// RemoveHostDevice requests the guest to release a PCI device of the host, and
// waits like [Client.RemoveDisk]. The host can use the device again afterwards.
func (c *Client) RemoveHostDevice(ctx context.Context, name, id string) error {
	return c.removeDevice(ctx, name, "host-devices", id)
}

// removeDevice removes a device.
func (c *Client) removeDevice(ctx context.Context, name, kind, id string) error {
	path := vmPath(name, kind, id)
	vm, err := do[VM](ctx, c, request{method: http.MethodDelete, path: path})
	if err != nil {
		return err
	}
	if !vm.has(kind, id) {
		return vm.lostWrites(kind, id)
	}
	for event, err := range c.Events(ctx, name, 0) {
		if err != nil {
			return err
		}
		switch event.Type {
		case EventDiskRemoved, EventNetworkRemoved, EventShareRemoved, EventVhostUserRemoved,
			EventPmemRemoved, EventHostDeviceRemoved, EventStopped, EventMissed:
		default:
			continue
		}
		// The event may belong to an earlier device with this ID.
		vm, err := c.VM(ctx, name)
		if err != nil {
			return err
		}
		if !vm.has(kind, id) || vm.State == StateStopped {
			return vm.lostWrites(kind, id)
		}
	}
	return fmt.Errorf("%w: the VM no longer exists", ErrInterrupted)
}

// lostWrites returns the error of a removed device whose overlay is incomplete,
// if it is such a disk. The tag of a shared directory can be the same as its ID.
func (v *VM) lostWrites(kind, id string) error {
	if problem := v.LostWrites[id]; problem != nil && kind != kindShares {
		return problem
	}
	return nil
}

// has returns whether a device has this ID. The tag of a shared directory can be
// the same as the ID of another device.
func (v *VM) has(kind, id string) bool {
	if kind == kindShares {
		return v.hasShare(id)
	}
	return v.hasDevice(id)
}

// hasShare returns whether a shared directory has this tag.
func (v *VM) hasShare(tag string) bool {
	return slices.ContainsFunc(v.Spec.Shares, func(share Share) bool { return share.Tag == tag })
}

// hasDevice returns whether a disk, a network card, a vhost-user device, a pmem
// device or a PCI device of the host has this ID.
func (v *VM) hasDevice(id string) bool {
	for _, disk := range v.Spec.Disks {
		if disk.ID == id {
			return true
		}
	}
	for _, card := range v.Spec.Networks {
		if card.ID == id {
			return true
		}
	}
	for _, device := range v.Spec.VhostUser {
		if device.ID == id {
			return true
		}
	}
	for _, device := range v.Spec.Pmem {
		if device.ID == id {
			return true
		}
	}
	for _, device := range v.Spec.HostDevices {
		if device.ID == id {
			return true
		}
	}
	return false
}

// freeID returns the first ID with this prefix that no device of the VM has.
func (c *Client) freeID(ctx context.Context, name, prefix string) (string, error) {
	vm, err := c.VM(ctx, name)
	if err != nil {
		return "", err
	}
	for number := 0; ; number++ {
		if id := fmt.Sprintf("%s%d", prefix, number); !vm.hasDevice(id) && !vm.hasShare(id) {
			return id, nil
		}
	}
}

// disk opens the files of a new disk.
func (r *resources) disk(ctx context.Context, disk Disk) (*addDisk, error) {
	if len(disk.ReferencedFiles) > 0 {
		return nil, fmt.Errorf("a disk with referenced files cannot be added to a running VM; "+
			"convert its image with \"kiln disk convert\": %w", errors.ErrUnsupported)
	}
	body := &addDisk{Disk: disk}
	if disk.Server == nil {
		image, err := openImage(disk.Path, !disk.ReadOnly && !disk.hasOverlay(), disk.openFlags())
		if err != nil {
			return nil, err
		}
		r.opened = append(r.opened, image)
		body.Image = r.passed.add(image)
	} else {
		connection, directory, err := connectToDiskServer(ctx, disk.Path, disk.Server)
		if err != nil {
			return nil, err
		}
		r.opened = append(r.opened, connection, directory)
		body.Image = r.passed.add(connection)
		passed := r.passed.add(directory)
		body.ServerDirectory = &passed
	}
	if !disk.hasOverlay() {
		return body, nil
	}
	overlay := NewOverlay{Path: disk.Overlay, TemporaryDirectory: disk.TemporaryOverlay}
	sent, err := r.overlay(overlay, disk.openFlags())
	if errors.Is(err, fs.ErrExist) {
		sent, err = r.existingOverlay(disk.Overlay, disk.openFlags())
	}
	body.Overlay = &overlayFiles{Writable: sent.Writable, Readable: sent.Readable}
	return body, err
}

// openFlags returns the flags that every open of a file of the disk needs. The
// process of a VM cannot change the flags of a file that it receives.
func (d Disk) openFlags() int {
	if d.DirectIO {
		return directFlag
	}
	return 0
}

// openImage opens an image file or a block device with additional flags.
func openImage(path string, isWritable bool, flags int) (*os.File, error) {
	// The open of a FIFO could block forever.
	status, err := os.Stat(path)
	if err != nil {
		return nil, err
	}
	isBlockDevice := status.Mode()&(fs.ModeDevice|fs.ModeCharDevice) == fs.ModeDevice
	if !status.Mode().IsRegular() && !isBlockDevice {
		return nil, fmt.Errorf("%s is neither a regular file nor a block device: %w",
			path, fs.ErrInvalid)
	}
	switch {
	case !isWritable:
		return os.OpenFile(path, os.O_RDONLY|flags, 0)
	case isBlockDevice:
		// The exclusive open fails if the host has mounted the device.
		return os.OpenFile(path, os.O_RDWR|os.O_EXCL|flags, 0)
	default:
		return os.OpenFile(path, os.O_RDWR|flags, 0)
	}
}

// existingOverlay opens an overlay that a disk has used before.
func (r *resources) existingOverlay(path string, flags int) (sentOverlay, error) {
	writable, err := os.OpenFile(path, os.O_RDWR|flags, 0)
	if err != nil {
		return sentOverlay{}, err
	}
	r.opened = append(r.opened, writable)
	readable, err := os.OpenFile(path, os.O_RDONLY|flags, 0)
	if err != nil {
		return sentOverlay{}, err
	}
	r.opened = append(r.opened, readable)
	return sentOverlay{Writable: r.passed.add(writable), Readable: r.passed.add(readable)}, nil
}

// hostDevice opens the files of a PCI device of the host.
func (r *resources) hostDevice(device HostDevice) (*addHostDevice, error) {
	files, err := findVFIOFiles("/", device.Address)
	if err != nil {
		return nil, err
	}
	var passed [2]passedFile
	for i, path := range []string{files.device, files.memory} {
		file, err := os.OpenFile(path, os.O_RDWR, 0)
		if err != nil {
			return nil, fmt.Errorf("the PCI device %s: %w", device.Address, err)
		}
		r.opened = append(r.opened, file)
		passed[i] = r.passed.add(file)
	}
	return &addHostDevice{
		HostDevice: device, Device: passed[0], Memory: passed[1], Group: files.group,
	}, nil
}
