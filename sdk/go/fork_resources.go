package kiln

import (
	"context"
	"errors"
	"fmt"
	"io/fs"
	"net"
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"
)

// resources contains the files that a VM and its children need for a fork. The
// process of a VM cannot open files, so this program creates and sends them.
type resources struct {
	// passed contains the files that are sent with the request.
	passed passedFiles
	// opened contains the files to close.
	opened []*os.File
	// paths contains the paths that were created.
	paths []string
	// sockets contains the sockets among them, by path.
	sockets map[string]*createdSocket
	// unused contains the created paths that turned out to be unnecessary.
	unused []string
}

// closeFiles closes all opened files. Processes that received a file keep it
// open.
func (r *resources) closeFiles() {
	for _, file := range r.opened {
		file.Close()
	}
	r.opened = nil
}

// remove removes everything that was created.
func (r *resources) remove() error {
	return r.removePaths(r.paths)
}

// removePaths removes files, except for sockets that another process has replaced.
func (r *resources) removePaths(paths []string) error {
	var err error
	for _, path := range paths {
		if socket := r.sockets[path]; socket != nil && !socket.isPresent() {
			continue
		}
		if removed := os.Remove(path); !errors.Is(removed, fs.ErrNotExist) {
			err = errors.Join(err, removed)
		}
	}
	return err
}

// endChildren kills the existing children after a fork without a response.
func (r *resources) endChildren(ctx context.Context, children []Child) {
	ctx, cancel := afterwards(ctx)
	defer cancel()
	// Once this program has closed its copy of a child's socket, only the child
	// itself can answer on it. The request waits while the child is being created.
	// Every child must receive one before the time limit, even if none answers.
	r.closeFiles()
	var requests sync.WaitGroup
	for _, child := range children {
		requests.Go(func() {
			client := &Client{socket: child.Socket, created: r.sockets[child.Socket]}
			_ = client.Delete(ctx, child.Name)
		})
	}
	requests.Wait()
}

// cleanupPatience is the time limit of each request of a cleanup. Tests shorten
// it.
var cleanupPatience = 5 * time.Second

// afterwards returns a context for the cleanup, which is valid even if the
// original context has ended.
func afterwards(ctx context.Context) (context.Context, context.CancelFunc) {
	return context.WithTimeout(context.WithoutCancel(ctx), cleanupPatience)
}

// overlaysInUse asks a VM which overlays and layers it uses after a failed
// request. The VM may use all of ofVM if it does not answer in time. The error
// says that the VM is unknown.
func overlaysInUse(ctx context.Context, c *Client, name string, ofVM []string) (map[string]bool, error) {
	ctx, cancel := afterwards(ctx)
	defer cancel()
	vm, err := c.VM(ctx, name)
	used := make(map[string]bool)
	switch {
	case err == nil:
		for _, disk := range vm.Spec.Disks {
			used[disk.Overlay] = true
			// Another fork makes the overlay a layer.
			for _, layer := range disk.Layers {
				used[layer] = true
			}
		}
	case ctx.Err() != nil:
		// The VM is still busy, possibly with the request.
		for _, path := range ofVM {
			used[path] = true
		}
	}
	return used, err
}

// removeUnused removes the files of a failed request. The VM itself may
// nevertheless write to its new overlays, which are in ofVM.
func (r *resources) removeUnused(ctx context.Context, c *Client, name string, ofVM []string) error {
	used, err := overlaysInUse(ctx, c, name, ofVM)
	var unused []string
	for _, path := range r.paths {
		// If the overlay in use is unknown, the file may contain data and is kept.
		status, statErr := os.Stat(path)
		isEmpty := statErr == nil && (!status.Mode().IsRegular() || status.Size() == 0)
		if !used[path] && (err == nil || isEmpty) {
			unused = append(unused, path)
		}
	}
	return r.removePaths(unused)
}

// child creates the resources of a child.
func (r *resources) child(parent Spec, child Child) (newChild, error) {
	sent := newChild{
		Name:   child.Name,
		Keep:   child.KeepOutput,
		Stdin:  r.passed.addOptional(child.Stdin),
		Stdout: r.passed.addOptional(child.Stdout),
		Stderr: r.passed.addOptional(child.Stderr),

		Metadata: child.Metadata,
	}
	listener, err := r.listen(child.Socket)
	if err != nil {
		return sent, err
	}
	sent.Listener = listener
	if child.VsockSocket != "" {
		if err := makeAbsolute(&child.VsockSocket); err != nil {
			return sent, err
		}
		listener, err := r.listen(child.VsockSocket)
		if err != nil {
			return sent, err
		}
		sent.Vsock = &newVsock{Listener: listener, Socket: child.VsockSocket, CID: child.CID}
	}
	for id, network := range child.Networks {
		card := networkCard(parent, id)
		if network.Device == nil {
			// Without these files, Kiln serves the card itself.
			network.Vhost, _ = r.vhost(card)
		}
		if sent.Networks == nil {
			sent.Networks = make(map[string]newNetwork)
		}
		if sent.Networks[id], err = r.network(card, network); err != nil {
			return sent, fmt.Errorf("network card %s: %w", id, err)
		}
	}
	sent.Disks, err = r.overlays(parent.Disks, child.Disks)
	return sent, err
}

// makeAbsolute converts relative paths to absolute ones, because Kiln has another
// working directory and refuses relative paths. Empty paths stay empty.
func makeAbsolute(paths ...*string) error {
	for _, path := range paths {
		if *path == "" {
			continue
		}
		absolute, err := filepath.Abs(*path)
		if err != nil {
			return err
		}
		*path = absolute
	}
	return nil
}

// listen creates a listening socket that only this user can connect to.
func (r *resources) listen(path string) (passedFile, error) {
	// The socket is created under a temporary name, because it exists before its
	// permissions are set.
	unfinished := path + "." + strconv.Itoa(os.Getpid())
	listener, err := net.ListenUnix("unix", &net.UnixAddr{Name: unfinished, Net: "unix"})
	if err != nil {
		return passedFile{}, err
	}
	defer listener.Close()
	listener.SetUnlinkOnClose(false)
	defer os.Remove(unfinished)
	if err := os.Chmod(unfinished, 0o600); err != nil {
		return passedFile{}, err
	}
	// Unlike a rename, a link does not replace an existing file.
	if err := os.Link(unfinished, path); err != nil {
		return passedFile{}, err
	}
	r.paths = append(r.paths, path)
	// The removal of the other name changes neither the number of the file nor the
	// time of its last modification.
	socket, err := newCreatedSocket(path)
	if err != nil {
		return passedFile{}, err
	}
	if r.sockets == nil {
		r.sockets = make(map[string]*createdSocket)
	}
	r.sockets[path] = socket
	file, err := listener.File()
	if err != nil {
		return passedFile{}, err
	}
	r.opened = append(r.opened, file)
	return r.passed.add(file), nil
}

// networkCard returns the network card with this ID. The VM refuses an unknown
// one.
func networkCard(parent Spec, id string) Network {
	for _, card := range parent.Networks {
		if card.ID == id {
			return card
		}
	}
	return Network{ID: id}
}

// network opens the tap device of a network card, unless it is open.
func (r *resources) network(card Network, network ChildNetwork) (newNetwork, error) {
	if network.Device == nil {
		files, mtu, err := openTap(network.Tap, max(card.Queues, 1))
		if err != nil {
			return newNetwork{}, err
		}
		r.opened = append(r.opened, files...)
		network.Device, network.OtherQueues, network.MTU = files[0], files[1:], mtu
	}
	return r.passed.addNetwork(network, 0), nil
}

// countOverlayFiles returns the number of files for the new overlays of a VM and its
// children. Each overlay is opened twice.
func countOverlayFiles(disks []Disk, children int) int {
	count := 0
	for _, disk := range disks {
		if disk.hasOverlay() {
			count += 2 * (1 + children)
		}
	}
	return count
}

// overlays creates a new overlay for each disk that has one, as specified by
// the caller or of the same kind as before.
func (r *resources) overlays(
	disks []Disk, chosen map[string]NewOverlay,
) (map[string]sentOverlay, error) {
	for id := range chosen {
		if !slices.ContainsFunc(disks, func(disk Disk) bool { return disk.ID == id && disk.hasOverlay() }) {
			return nil, fmt.Errorf("the VM has no disk %s with an overlay", id)
		}
	}
	sent := make(map[string]sentOverlay)
	for _, disk := range disks {
		if !disk.hasOverlay() {
			continue
		}
		overlay, isChosen := chosen[disk.ID]
		if !isChosen {
			overlay = NewOverlay{TemporaryDirectory: disk.TemporaryOverlay}
		}
		// The number was only valid for the request that created the VM.
		if !isChosen && strings.HasPrefix(disk.TemporaryOverlay+disk.Overlay, descriptorDirectory) {
			return nil, fmt.Errorf("disk %s: its overlay was passed as a file descriptor, "+
				"so the location of a new one must be specified", disk.ID)
		}
		var err error
		if overlay == (NewOverlay{}) {
			sent[disk.ID], err = r.overlayBeside(disk.Overlay, disk.openFlags())
		} else {
			sent[disk.ID], err = r.overlay(overlay, disk.openFlags())
		}
		if err != nil {
			return nil, fmt.Errorf("disk %s: %w", disk.ID, err)
		}
	}
	return sent, nil
}

// overlayBeside creates a file next to an overlay, with the next unused number.
func (r *resources) overlayBeside(path string, flags int) (sentOverlay, error) {
	if err := checkOverlay(path); err != nil {
		return sentOverlay{}, err
	}
	// An earlier fork may have added a number.
	extension := filepath.Ext(path)
	if _, err := strconv.ParseUint(strings.TrimPrefix(extension, "."), 10, 32); err == nil {
		path = strings.TrimSuffix(path, extension)
	}
	for number := 1; ; number++ {
		sent, err := r.overlay(NewOverlay{Path: fmt.Sprintf("%s.%d", path, number)}, flags)
		if !errors.Is(err, fs.ErrExist) {
			return sent, err
		}
	}
}

// overlay creates an overlay and opens it twice, with additional flags. A
// process that later uses it as a layer must not be able to modify it.
func (r *resources) overlay(overlay NewOverlay, flags int) (sentOverlay, error) {
	if err := makeAbsolute(&overlay.Path, &overlay.TemporaryDirectory); err != nil {
		return sentOverlay{}, err
	}
	var writable *os.File
	var err error
	if overlay.TemporaryDirectory != "" {
		// The name has a unique number and is removed immediately.
		writable, err = os.CreateTemp(overlay.TemporaryDirectory, ".kiln-overlay-*")
	} else {
		writable, err = os.OpenFile(overlay.Path, os.O_RDWR|os.O_CREATE|os.O_EXCL, 0o600)
	}
	if err != nil {
		return sentOverlay{}, err
	}
	r.opened = append(r.opened, writable)
	r.paths = append(r.paths, writable.Name())
	if flags != 0 {
		// A file system that refuses the flags can do so after it has created the file,
		// so the file is created without them.
		writable, err = os.OpenFile(writable.Name(), os.O_RDWR|flags, 0)
		if err != nil {
			return sentOverlay{}, err
		}
		r.opened = append(r.opened, writable)
	}
	readable, err := os.OpenFile(writable.Name(), os.O_RDONLY|flags, 0)
	if err != nil {
		return sentOverlay{}, err
	}
	r.opened = append(r.opened, readable)
	if overlay.TemporaryDirectory != "" {
		if err := os.Remove(writable.Name()); err != nil {
			return sentOverlay{}, err
		}
	}
	return sentOverlay{
		Overlay:          overlay.Path,
		TemporaryOverlay: overlay.TemporaryDirectory,
		Writable:         r.passed.add(writable),
		Readable:         r.passed.add(readable),
	}, nil
}
