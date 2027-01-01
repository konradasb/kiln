package diskserver

import (
	"context"
	"errors"
	"fmt"
	"log/slog"
	"net"
	"slices"

	"github.com/konradasb/kiln/sdk/go/internal/messagesocket"
	"github.com/konradasb/kiln/sdk/go/internal/readonly"
)

// defaultConnections is the default number of connections of a process. One
// program can open the connections for the disks of many VMs.
const defaultConnections = 256

// Server provides VMs with their disks.
type Server struct {
	// Open returns the image with a name, which is in the field Server.Image of
	// the disk. The name comes from the VM process, so check it before you use it in
	// a path. VMs that share a cache file must get the same Image. An error prevents
	// the start of the VM, which reports it. The context ends when the VM ends.
	Open func(ctx context.Context, name string) (*Image, error)
	// ConnectionsPerProcess is the maximum number of concurrent connections of a
	// process. [Server.Serve] refuses further ones, so that one VM process cannot
	// use up the open files of the server. Zero means 256.
	//
	// A VM has one connection for each disk, and one for each layer of a disk until
	// the layer is complete. If the disk was added to a running VM, the program that
	// added it opens the first connection, and one helper process opens all later
	// ones of the VM and its forks. Increase the number if you need more.
	ConnectionsPerProcess int
	// Log receives the errors of [Server.Serve], and the panics of [Source.Fetch].
	// Nil means [slog.Default].
	Log *slog.Logger
}

// Listen creates a socket for connections from Kiln. A process that can replace
// the socket controls the disks of the guests, so other users must not have
// write access to its directory.
//
// The path must not exist. A server that was killed leaves its socket there.
// Remove it before the next call, but only if no other server uses it.
func Listen(path string) (*net.UnixListener, error) {
	return messagesocket.Listen(path)
}

// Serve provides all connecting VMs with their disks until the context ends. It
// then closes the listener, and returns after all connections have ended. The
// VMs continue to run, and connect to the next server on the same path.
func (s *Server) Serve(ctx context.Context, listener *net.UnixListener) error {
	limit := s.ConnectionsPerProcess
	if limit <= 0 {
		limit = defaultConnections
	}
	acceptor := messagesocket.Acceptor{
		Serve: s.ServeConnection, Limit: limit, Failure: "cannot provide the disk of a VM", Log: s.Log,
	}
	return acceptor.Accept(ctx, listener)
}

// ServeConnection provides the VM at the other end with a disk, and closes the
// connection. It returns nil after the VM or the context has ended.
func (s *Server) ServeConnection(ctx context.Context, connection *net.UnixConn) error {
	return messagesocket.Converse(ctx, connection, func(connection messagesocket.Connection) error {
		return s.serve(ctx, connection)
	})
}

// serve provides a VM with a disk until the VM or the context ends. It then
// closes the connection.
func (s *Server) serve(ctx context.Context, connection messagesocket.Connection) error {
	converse := func(ctx context.Context, received <-chan []byte) error {
		return s.converse(ctx, connection, received)
	}
	return messagesocket.Hold(ctx, connection, s.Log, converse, func(err error) any {
		if ctx.Err() != nil {
			// The VM continues with the next server.
			return nil
		}
		return toKiln{Failed: messagesocket.Failure(err)}
	})
}

// converse exchanges messages with a VM until the context ends.
func (s *Server) converse(
	ctx context.Context, connection messagesocket.Connection, received <-chan []byte,
) error {
	message, err := messagesocket.Next[fromKiln](ctx, received)
	if err != nil {
		return err
	}
	image, err := s.open(ctx, message)
	if err != nil {
		return err
	}
	if err := image.cache.check(); err != nil {
		return err
	}
	// From the welcome on, the fetches must not end with another VM.
	client := image.attach(s.Log)
	defer image.detach(client)
	if err := welcomeTo(connection, image); err != nil {
		return err
	}
	for {
		if err := image.cache.check(); err != nil {
			return err
		}
		for _, news := range image.newsFor(client) {
			if err := connection.Send(image.message(news), nil); err != nil {
				return err
			}
		}
		select {
		case <-client.wake:
		case packet := <-received:
			if err := answer(image, client, packet); err != nil {
				return messagesocket.InPacket(err)
			}
		case <-ctx.Done():
			return context.Cause(ctx)
		}
	}
}

// open returns the image that the first message of a VM names.
func (s *Server) open(ctx context.Context, message fromKiln) (*Image, error) {
	hello := message.Hello
	switch {
	case message.Failed != nil:
		return nil, fmt.Errorf("Kiln failed: %s", message.Failed.Message)
	case hello == nil:
		return nil, errors.New("the first message is not `hello`")
	case !slices.Contains(hello.Versions, version):
		return nil, fmt.Errorf("the protocol versions %v are not supported, only %d", hello.Versions, version)
	}
	image, err := s.Open(ctx, hello.Image)
	if err == nil && image == nil {
		err = fmt.Errorf("the image %q does not exist", hello.Image)
	}
	return image, err
}

// welcomeTo offers an image to a VM. Each VM receives its own open file, because
// the status flags of a file apply to all its users.
func welcomeTo(connection messagesocket.Connection, image *Image) error {
	file, err := readonly.Reopen(image.cache.File)
	if err != nil {
		return fmt.Errorf("cannot open the cache file for reading: %w", err)
	}
	// Kiln has its own descriptor after this.
	defer file.Close()
	welcome := welcome{Version: version, DiskBytes: image.source.Size, PieceBytes: image.source.PieceSize}
	return connection.Send(toKiln{Welcome: &welcome}, file)
}

// answer processes a message after the first.
func answer(image *Image, client *client, packet []byte) error {
	message, err := messagesocket.Parse[fromKiln](packet)
	switch {
	case err != nil:
		return err
	case message.Want != nil:
		return image.want(client, *message.Want)
	case message.Failed != nil:
		return fmt.Errorf("Kiln failed: %s", message.Failed.Message)
	default:
		return errors.New("unexpected second `hello`")
	}
}
