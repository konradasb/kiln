package kiln

import (
	"context"
	"errors"
	"fmt"
	"io/fs"
	"net"
	"syscall"
	"time"
)

// agentPort is the vsock port of the agent.
const agentPort = 1023

// agentPatience is the default time limit for the agent to start.
const agentPatience = 10 * time.Second

// ErrAgentProtocol means that the connection to the agent failed, or that the
// program in the guest is not the agent.
var ErrAgentProtocol = errors.New("kiln: the connection to the guest agent failed")

// Agent is a client of the program kiln-agent in a guest, which runs commands,
// copies files and connects to servers. The guest must start this program itself.
//
// The guest is not trusted. Its responses can have any content, but they are
// never written to a path that the caller did not specify.
type Agent struct {
	vsock       guestVsock
	patience    time.Duration
	maxCopySize ByteSize
}

// AgentOption is an option of [NewAgent].
type AgentOption func(*Agent)

// WithPatience sets the time limit for the agent to start, for example in a
// guest that is still booting. For [Agent.Dial], it includes the start of the
// server. The default is ten seconds. Only the context limits later operations.
func WithPatience(patience time.Duration) AgentOption {
	return func(a *Agent) { a.patience = patience }
}

// WithMaxCopySize sets the maximum size of the data that [Agent.CopyOut] accepts
// from the guest, which is unlimited by default. The size includes the content of
// all files, and 4 KiB for each file, directory and link in a copied directory.
func WithMaxCopySize(size ByteSize) AgentOption {
	return func(a *Agent) { a.maxCopySize = size }
}

// NewAgent returns a client of the agent in the guest with this [Vsock.Socket].
// It does not connect yet. For a VM on another host, use [Client.Agent].
func NewAgent(socket string, options ...AgentOption) *Agent {
	return newAgent(vsockAt(socket), options)
}

// newAgent returns a client of the agent in the guest with this vsock.
func newAgent(vsock guestVsock, options []AgentOption) *Agent {
	agent := &Agent{vsock: vsock, patience: agentPatience, maxCopySize: unlimited}
	for _, option := range options {
		option(agent)
	}
	return agent
}

// Ready waits until the agent accepts connections.
func (a *Agent) Ready(ctx context.Context) error {
	conn, err := a.connect(ctx)
	if err != nil {
		return err
	}
	return conn.Close()
}

// connect connects to the agent.
func (a *Agent) connect(ctx context.Context) (net.Conn, error) {
	ctx, cancel := context.WithTimeout(ctx, a.patience)
	defer cancel()
	conn, err := a.vsock.dial(ctx, agentPort)
	if err != nil {
		return nil, fmt.Errorf("kiln: cannot connect to the guest agent: %w", err)
	}
	return conn, nil
}

// AgentError is an error of the agent. It matches [fs.ErrNotExist],
// [fs.ErrPermission], [ErrPortClosed] and [syscall.ECONNRESET] with [errors.Is].
type AgentError struct {
	// Reason is "not-found", "not-permitted", "invalid-request", "port-closed",
	// "connection-reset" or "failed". Newer agents may have other reasons.
	Reason string `json:"reason"`

	// Message is the error message of the guest.
	Message string `json:"message"`
}

// Error returns the message.
func (e *AgentError) Error() string {
	return "kiln: the guest agent refused the request: " + e.Message
}

// Is returns whether target corresponds to the reason.
func (e *AgentError) Is(target error) bool {
	switch e.Reason {
	case "not-found":
		return target == fs.ErrNotExist
	case "not-permitted":
		return target == fs.ErrPermission
	case "port-closed":
		return target == ErrPortClosed
	case "connection-reset":
		return target == syscall.ECONNRESET
	default:
		return false
	}
}
