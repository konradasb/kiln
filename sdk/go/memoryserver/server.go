package memoryserver

import (
	"context"
	"log/slog"
	"net"

	"github.com/konradasb/kiln/sdk/go/internal/messagesocket"
)

// defaultParallel is the default number of concurrent fetches.
const defaultParallel = 16

// Server provides VMs with their memory.
type Server struct {
	// Open returns the memory of a VM. An error kills the VM, which reports it.
	// The context ends when the VM ends or has received all of its memory.
	Open func(ctx context.Context, vm VM) (*Memory, error)
	// Parallel is the number of concurrent fetches for each VM. Zero means 16. At
	// most half of them are used to prefetch.
	Parallel int
	// Log receives the errors of [Server.Serve]. Nil means [slog.Default].
	Log *slog.Logger
}

// Listen creates a socket for connections from Kiln. A process that can replace
// the socket controls the memory of the guests, so other users must not have
// write access to its directory.
func Listen(path string) (*net.UnixListener, error) {
	return messagesocket.Listen(path)
}

// Serve provides all connecting VMs with their memory until the context ends.
// It then closes the listener, and returns after all connections have ended.
// VMs that have not received all of their memory by then are killed.
func (s *Server) Serve(ctx context.Context, listener *net.UnixListener) error {
	return messagesocket.Accept(ctx, listener, s.Log, "cannot provide the memory of a VM", s.ServeConnection)
}

// ServeConnection provides the VM at the other end with its memory, and closes
// the connection. It returns nil after the VM has received all of its memory or
// has ended.
func (s *Server) ServeConnection(ctx context.Context, connection *net.UnixConn) error {
	return messagesocket.Converse(ctx, connection, func(connection messagesocket.Connection) error {
		return serve(ctx, connection, s)
	})
}

// parallel returns the number of concurrent fetches.
func (s *Server) parallel() int {
	if s.Parallel <= 0 {
		return defaultParallel
	}
	return s.Parallel
}
