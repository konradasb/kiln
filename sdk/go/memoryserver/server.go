package memoryserver

import (
	"context"
	"log/slog"
	"net"

	"github.com/konradasb/kiln/sdk/go/internal/messagesocket"
)

// defaultParallel is the default number of concurrent fetches.
const defaultParallel = 16

// defaultConnections is the default number of connections of a process. One
// program can open the connections of many VMs, and pass them to Kiln.
const defaultConnections = 256

// Server provides VMs with their memory.
type Server struct {
	// Open returns the memory of a VM. An error kills the VM, which reports it.
	// The context ends when the VM ends or has received all of its memory.
	Open func(ctx context.Context, vm VM) (*Memory, error)
	// Parallel is the number of concurrent fetches for each VM. Zero means 16. At
	// most half of them are used to prefetch.
	Parallel int
	// ConnectionsPerProcess is the maximum number of concurrent connections of a
	// process. [Server.Serve] refuses further ones, so that one VM process cannot
	// use up the open files of the server. A VM has one connection. If your program
	// opens the connections of many VMs, and passes them to Kiln, set this to at
	// least the number of these VMs. Zero means 256.
	ConnectionsPerProcess int
	// Log receives the errors of [Server.Serve]. Nil means [slog.Default].
	Log *slog.Logger
}

// Listen creates a socket for connections from Kiln. A process that can replace
// the socket controls the memory of the guests, so other users must not have
// write access to its directory.
//
// The path must not exist. A server that was killed leaves its socket there.
// Remove it before the next call, but only if no other server uses it.
func Listen(path string) (*net.UnixListener, error) {
	return messagesocket.Listen(path)
}

// Serve provides all connecting VMs with their memory until the context ends.
// It then closes the listener, and returns after all connections have ended.
// VMs that have not received all of their memory by then connect to the next
// server at the same path, or are killed if their memory has no
// [Memory.Identity].
func (s *Server) Serve(ctx context.Context, listener *net.UnixListener) error {
	limit := s.ConnectionsPerProcess
	if limit <= 0 {
		limit = defaultConnections
	}
	acceptor := messagesocket.Acceptor{
		Serve: s.ServeConnection, Limit: limit, Failure: "cannot provide the memory of a VM", Log: s.Log,
	}
	return acceptor.Accept(ctx, listener)
}

// ServeConnection provides the VM at the other end with its memory, and closes
// the connection. It returns nil after the VM has received all of its memory or
// has ended, or when the context has ended and the VM connects to the next
// server.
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
