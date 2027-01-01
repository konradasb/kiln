package kiln

import (
	"context"
	"io"
	"net"
	"net/http"
	"regexp"
)

// consoleProtocol is the protocol of a console connection after the upgrade.
const consoleProtocol = "kiln-console"

// debuggerProtocol is the protocol of a debugger connection after the upgrade.
const debuggerProtocol = "kiln-debugger"

// vsockProtocol is the protocol of a vsock connection after the upgrade.
const vsockProtocol = "kiln-vsock"

// Client sends requests to a Kiln process on this host or on another one. Each
// request uses its own connection, so a client does not need to be closed. A
// client is safe for concurrent use.
type Client struct {
	// Exactly one of these fields is set.
	socket string
	remote *remoteHost

	// created is set if this program has created the socket. A connection to another
	// socket at the same path then fails.
	created *createdSocket

	// traceParent is the header with the trace context, or empty.
	traceParent string
}

// NewClient returns a client of the Kiln process with this API socket. It does
// not connect yet. The socket of a VM that "kiln run --detach" has created is
// $XDG_RUNTIME_DIR/kiln/NAME/api.sock or /run/kiln/NAME/api.sock.
//
// If the socket belongs to a user other than root and the current one, its
// process must have this user. The path may contain a symbolic link only if root
// or the current user controls the link. Otherwise requests fail with
// [ErrNotConnected].
func NewClient(socket string) *Client {
	return &Client{socket: socket}
}

// Socket returns the path of the socket. It is empty for a remote client.
func (c *Client) Socket() string {
	return c.socket
}

// traceContext matches a trace context of W3C Trace Context.
var traceContext = regexp.MustCompile("^[0-9a-f]{2}-[0-9a-f]{32}-[0-9a-f]{16}-[0-9a-f]{2}$")

// WithTraceContext returns a client for the same process whose requests belong
// to a trace of OpenTelemetry. The argument is the context of the current span,
// in the format of the HTTP header "traceparent" of W3C Trace Context. An
// invalid value has no effect, as the specification requires. How the kiln
// process exports its spans is in
// https://github.com/konradasb/kiln/blob/main/docs/tracing.md.
func (c *Client) WithTraceContext(traceparent string) *Client {
	traced := *c
	traced.traceParent = ""
	if traceContext.MatchString(traceparent) {
		traced.traceParent = traceparent
	}
	return &traced
}

// createVM is the request to create a VM, from either a spec or a snapshot.
type createVM struct {
	Spec     *Spec    `json:"spec,omitempty"`
	Snapshot *savedVM `json:"snapshot,omitempty"`
	Start    bool     `json:"start,omitempty"`

	// Networks contains the networks in networks after their files have got
	// numbers.
	Networks map[string]newNetwork `json:"networks,omitempty"`

	// networks contains the networks that the caller has created.
	networks map[string]ChildNetwork
}

// CreateOption is an option of [Client.Create] and [Client.Run].
type CreateOption interface {
	applyToCreate(*createVM)
}

// Create creates a VM without starting it. Each Kiln process runs at most one
// VM. If there is one already, the error is [ErrVMExists].
//
// A path such as "/dev/fd/5", which is also valid as a tap device, refers to
// file descriptor 5 of this process. Kiln receives the open file, so it does
// not need permission to open it. The file must stay open until Create returns.
// A layer of a disk can also be a file in an open directory, such as
// "/dev/fd/5/base.layer".
func (c *Client) Create(
	ctx context.Context, spec Spec, options ...CreateOption,
) (*VM, error) {
	return c.createFromSpec(ctx, createVM{Spec: &spec}, options)
}

// Run creates a VM and starts it.
func (c *Client) Run(ctx context.Context, spec Spec, options ...CreateOption) (*VM, error) {
	return c.createFromSpec(ctx, createVM{Spec: &spec, Start: true}, options)
}

// createFromSpec creates a VM from a spec with these options.
func (c *Client) createFromSpec(
	ctx context.Context, body createVM, options []CreateOption,
) (*VM, error) {
	for _, option := range options {
		option.applyToCreate(&body)
	}
	return c.create(ctx, body)
}

// create creates a VM.
func (c *Client) create(ctx context.Context, body createVM) (*VM, error) {
	descriptors := body.descriptors()
	files, err := body.numberNetworks(descriptors)
	if err != nil {
		return nil, err
	}
	return do[VM](ctx, c, request{
		method: http.MethodPost, path: "/v1/vms", body: body, descriptors: descriptors, files: files,
	})
}

// vmList is a list of VMs.
type vmList struct {
	VMs []VM `json:"vms"`
}

// VMs returns all VMs of the process, which are at most one.
func (c *Client) VMs(ctx context.Context) ([]VM, error) {
	list, err := do[vmList](ctx, c, request{method: http.MethodGet, path: "/v1/vms"})
	if err != nil {
		return nil, err
	}
	return list.VMs, nil
}

// VM returns the VM with this name. If it does not exist, the error is
// [ErrVMNotFound].
func (c *Client) VM(ctx context.Context, name string) (*VM, error) {
	return do[VM](ctx, c, request{method: http.MethodGet, path: vmPath(name)})
}

// Start starts a new or stopped VM.
func (c *Client) Start(ctx context.Context, name string) (*VM, error) {
	return c.act(ctx, name, "start")
}

// Shutdown presses the ACPI power button of a VM. The guest may take its time
// or ignore the request. [Client.Wait] waits until the VM has stopped.
func (c *Client) Shutdown(ctx context.Context, name string) (*VM, error) {
	return c.act(ctx, name, "shutdown")
}

// Stop kills a VM immediately, without a shutdown of the guest. The VM still
// exists and can be started again.
func (c *Client) Stop(ctx context.Context, name string) (*VM, error) {
	return c.act(ctx, name, "stop")
}

// Pause pauses a running VM. Its devices complete outstanding requests.
func (c *Client) Pause(ctx context.Context, name string) (*VM, error) {
	return c.act(ctx, name, "pause")
}

// Resume resumes a paused VM.
func (c *Client) Resume(ctx context.Context, name string) (*VM, error) {
	return c.act(ctx, name, "resume")
}

// act performs an action on a VM.
func (c *Client) act(ctx context.Context, name, action string) (*VM, error) {
	return do[VM](ctx, c, request{method: http.MethodPost, path: vmPath(name, action)})
}

// Delete kills and removes a VM. Its process then exits.
func (c *Client) Delete(ctx context.Context, name string) error {
	response, err := c.send(ctx, request{method: http.MethodDelete, path: vmPath(name)})
	if err != nil {
		return err
	}
	return response.Body.Close()
}

// Version returns the version of Kiln and the features that it supports.
func (c *Client) Version(ctx context.Context) (*Version, error) {
	return do[Version](ctx, c, request{method: http.MethodGet, path: "/v1/version"})
}

// Metrics returns what the VMs do, in the text format of Prometheus. What the
// numbers mean is in https://github.com/konradasb/kiln/blob/main/docs/metrics.md.
func (c *Client) Metrics(ctx context.Context) (string, error) {
	response, err := c.send(ctx, request{method: http.MethodGet, path: "/v1/metrics"})
	if err != nil {
		return "", err
	}
	defer response.Body.Close()
	text, err := readBody(ctx, response)
	return string(text), err
}

// Console connects to the console of a VM. Reads return the output of the guest
// from now on, and writes are input for the guest. The connection ends when the
// VM stops. The context applies only until Console returns.
func (c *Client) Console(ctx context.Context, name string) (io.ReadWriteCloser, error) {
	return c.upgrade(ctx, request{path: vmPath(name, "console")}, consoleProtocol)
}

// Debugger attaches a debugger to the kernel of a guest. The connection carries
// the remote protocol of GDB, which
// https://github.com/konradasb/kiln/blob/main/docs/debugging.md describes. The
// VM is paused until the debugger continues it. After the end of the connection,
// the guest continues, unless the VM was paused before. The context applies only
// until Debugger returns.
//
// It fails with [ErrDebuggerAttached] if the VM already has a debugger.
func (c *Client) Debugger(ctx context.Context, name string) (net.Conn, error) {
	return c.upgrade(ctx, request{path: vmPath(name, "debugger")}, debuggerProtocol)
}

// DialGuest connects to a vsock port of a guest, like the function [DialGuest].
// The VM can be on another host, because the connection uses the API instead of
// the vsock socket.
func (c *Client) DialGuest(ctx context.Context, name string, port uint32) (net.Conn, error) {
	return c.vsock(name).dial(ctx, port)
}

// Agent returns a client of the agent in the guest of a VM, which can be on
// another host. It does not connect yet.
func (c *Client) Agent(name string, options ...AgentOption) *Agent {
	return newAgent(c.vsock(name), options)
}

// vsock returns the access to the vsock of a guest through the API.
func (c *Client) vsock(name string) guestVsock {
	interval := portInterval
	if c.remote != nil {
		interval = remotePortInterval
	}
	return guestVsock{interval: interval, open: func(ctx context.Context) (net.Conn, error) {
		return c.upgrade(ctx, request{path: vmPath(name, "vsock")}, vsockProtocol)
	}}
}
