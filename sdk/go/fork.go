package kiln

import (
	"context"
	"errors"
	"fmt"
	"net/http"
	"net/netip"
	"os"
	"slices"
)

// Child describes a VM that [Client.Fork] creates.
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

// ChildNetwork is the backend of a network card of a child. The guest keeps its
// addresses, so this must be another network than that of the parent.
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

// NewOverlay is a new overlay for a disk, which receives all later writes of
// the guest. Exactly one of the fields is set.
type NewOverlay struct {
	// Path is the path of a file that does not exist yet.
	Path string

	// TemporaryDirectory is the directory for an unnamed overlay that is deleted
	// with the VM.
	TemporaryDirectory string
}

// Forks is the result of [Client.Fork].
type Forks struct {
	// VM is the current state of the parent. Its disks have new overlays if the
	// guest had written data.
	VM VM

	// Children contains the children in the order of the request.
	Children []ForkedChild
}

// ForkedChild is a child of a VM.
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

// forkOptions contains the options of a fork.
type forkOptions struct {
	paused   bool
	overlays map[string]NewOverlay
}

// ForkOption is an option of [Client.Fork].
type ForkOption interface {
	applyToFork(*forkOptions)
}

// forkOption is an option that applies only to a fork.
type forkOption func(*forkOptions)

func (o forkOption) applyToFork(options *forkOptions) { o(options) }

func (PausedOption) applyToFork(options *forkOptions) { options.paused = true }

// WithNewOverlays specifies the new overlays of the parent, by disk ID. The
// previous overlay becomes a layer that the parent and all children read. The
// default for a missing disk is the same as in [Child.Disks].
func WithNewOverlays(overlays map[string]NewOverlay) ForkOption {
	return forkOption(func(options *forkOptions) { options.overlays = overlays })
}

// The documents of the request and the response.
type (
	createForks struct {
		Children []newChild             `json:"children"`
		Disks    map[string]sentOverlay `json:"disks,omitempty"`
		Start    bool                   `json:"start,omitempty"`
	}
	newChild struct {
		Name     string                 `json:"name"`
		Listener passedFile             `json:"listener"`
		Stdin    *passedFile            `json:"stdin,omitempty"`
		Stdout   *passedFile            `json:"stdout,omitempty"`
		Stderr   *passedFile            `json:"stderr,omitempty"`
		Keep     ByteSize               `json:"keep,omitempty"`
		Networks map[string]newNetwork  `json:"networks,omitempty"`
		Vsock    *newVsock              `json:"vsock,omitempty"`
		Disks    map[string]sentOverlay `json:"disks,omitempty"`
		Metadata map[string]any         `json:"metadata,omitzero"`
	}
	newNetwork struct {
		Device      passedFile   `json:"device"`
		OtherQueues []passedFile `json:"other_queues,omitempty"`
		MTU         int          `json:"mtu"`
		Tap         string       `json:"tap,omitempty"`
		Address     netip.Addr   `json:"address,omitzero"`
		Rules       *passedFile  `json:"rules,omitempty"`
		Ports       []string     `json:"ports,omitempty"`
		Vhost       []passedFile `json:"vhost,omitempty"`
	}
	newVsock struct {
		Listener passedFile `json:"listener"`
		Socket   string     `json:"socket"`
		CID      uint32     `json:"cid,omitempty"`
	}
	sentOverlay struct {
		Overlay          string     `json:"overlay,omitempty"`
		TemporaryOverlay string     `json:"temporary_overlay,omitempty"`
		Writable         passedFile `json:"writable"`
		Readable         passedFile `json:"readable"`
	}
	forks struct {
		VM       VM            `json:"vm"`
		Children []forkedChild `json:"children"`
	}
	forkedChild struct {
		Name    string       `json:"name"`
		Process *HostProcess `json:"process"`
		Problem *Error       `json:"problem"`
	}
)

// Fork creates clones of a VM, each in its own process, which continue from the
// current state of its memory and disks. The VM is paused for some
// milliseconds. Its spec requires [Lifecycle.Forkable], and an overlay for each
// writable disk.
//
//	forks, err := client.Fork(ctx, "web", []kiln.Child{
//		{Name: "web-1", Socket: "/run/web-1.sock", VsockSocket: "/run/web-1.vsock"},
//		{Name: "web-2", Socket: "/run/web-2.sock", VsockSocket: "/run/web-2.vsock"},
//	})
//
// If Fork fails or its context ends, all children are killed and their files
// are removed. If the host cannot create some of the children, the others
// exist, and [ForkedChild.Err] contains the reason.
//
// A request can contain 253 open files, which is enough for 60 children with
// two sockets and one overlay each. For more children, pause the VM and fork it
// several times.
//
// If the parent has a [NetworkAutomatic] or [NetworkUser] network, specify
// another one for each child. [CreateNetworks] creates them.
func (c *Client) Fork(
	ctx context.Context, name string, children []Child, options ...ForkOption,
) (*Forks, error) {
	var chosen forkOptions
	for _, option := range options {
		option.applyToFork(&chosen)
	}
	if c.remote != nil {
		return nil, errFilesNotSent
	}
	vm, err := c.VM(ctx, name)
	if err != nil {
		return nil, err
	}
	if err := c.omitUnacceptedVhost(ctx, &vm.Spec); err != nil {
		return nil, err
	}
	if err := checkFileCount(countOverlayFiles(vm.Spec.Disks, len(children))); err != nil {
		return nil, fmt.Errorf("kiln: cannot fork the VM: %w", err)
	}

	var making resources
	defer making.closeFiles()
	body := createForks{Start: !chosen.paused}
	body.Disks, err = making.overlays(vm.Spec.Disks, chosen.overlays)
	ofParent := slices.Clone(making.paths)
	for _, child := range children {
		if err != nil {
			break
		}
		var sent newChild
		sent, err = making.child(vm.Spec, child)
		body.Children = append(body.Children, sent)
	}
	if err != nil {
		return nil, errors.Join(fmt.Errorf("kiln: cannot fork the VM: %w", err), making.remove())
	}
	answer, err := do[forks](ctx, c, request{
		method: http.MethodPost, path: vmPath(name, "forks"), body: body, files: making.passed,
	})
	if err == nil && len(answer.Children) != len(children) {
		err = fmt.Errorf("%w: the response has %d children instead of %d",
			ErrInvalidResponse, len(answer.Children), len(children))
	}
	if err != nil {
		if refusal := (*Error)(nil); !errors.As(err, &refusal) {
			// Without a valid response, the children may exist nevertheless.
			making.endChildren(ctx, children)
		}
		return nil, errors.Join(err, making.removeUnused(ctx, c, name, ofParent))
	}
	return finishFork(answer, children, body, &making), nil
}

// finishFork removes unused files, and returns the VM and its children. The
// response contains all children of the request.
func finishFork(answer *forks, children []Child, body createForks, making *resources) *Forks {
	result := &Forks{VM: answer.VM}
	// If the guest had written no data, the VM keeps its overlay.
	for _, disk := range answer.VM.Spec.Disks {
		if sent := body.Disks[disk.ID]; sent.Overlay != "" && sent.Overlay != disk.Overlay {
			making.unused = append(making.unused, sent.Overlay)
		}
	}
	for index, child := range answer.Children {
		forked := ForkedChild{Client: NewClient(children[index].Socket), Name: child.Name}
		switch {
		case child.Process != nil:
			forked.Process = *child.Process
		case child.Problem != nil:
			forked.Err = child.Problem
		default:
			forked.Err = fmt.Errorf("%w: the child has no process", ErrInvalidResponse)
		}
		if forked.Err != nil {
			making.unused = append(making.unused, body.Children[index].paths(children[index])...)
		}
		result.Children = append(result.Children, forked)
	}
	// A file that cannot be removed does no harm.
	_ = making.removePaths(making.unused)
	return result
}

// paths returns the paths of all files that were created for a child.
func (n newChild) paths(child Child) []string {
	paths := []string{child.Socket}
	if n.Vsock != nil {
		paths = append(paths, n.Vsock.Socket)
	}
	for _, disk := range n.Disks {
		if disk.Overlay != "" {
			paths = append(paths, disk.Overlay)
		}
	}
	return paths
}
