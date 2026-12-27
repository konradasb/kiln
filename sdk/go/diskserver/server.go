package diskserver

import (
	"context"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"net"
	"slices"

	"github.com/konradasb/kiln/sdk/go/internal/messagesocket"
)

// Server provides VMs with their disks.
type Server struct {
	// Open returns the image with a name, which is in the field Server.Image of
	// the disk. VMs that share a cache file must get the same Image. An error
	// prevents the start of the VM, which reports it. The context ends when the VM
	// ends.
	Open func(ctx context.Context, name string) (*Image, error)
	// Log receives the errors of [Server.Serve]. Nil means [slog.Default].
	Log *slog.Logger
}

// Listen creates a socket for connections from Kiln. A process that can replace
// the socket controls the disks of the guests, so other users must not have
// write access to its directory.
func Listen(path string) (*net.UnixListener, error) {
	return messagesocket.Listen(path)
}

// Serve provides all connecting VMs with their disks until the context ends. It
// then closes the listener, and returns after all connections have ended. The
// VMs continue to run, and connect to the next server on the same path.
func (s *Server) Serve(ctx context.Context, listener *net.UnixListener) error {
	return messagesocket.Accept(ctx, listener, s.Log, "cannot provide the disk of a VM", s.ServeConnection)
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
	conversation, end := context.WithCancelCause(ctx)
	defer end(nil)
	hellos := make(chan hello, 1)
	client := newClient()
	received := make(chan struct{})
	go func() {
		defer close(received)
		end(receive(conversation, connection, hellos, client))
	}()
	err := s.converse(conversation, connection, hellos, client)
	// Errors that result from the end of the connection, such as a cancelled
	// Open, are not reported.
	if cause := context.Cause(conversation); cause != nil {
		err = cause
	}
	switch {
	case ctx.Err() != nil || errors.Is(err, io.EOF):
		err = nil
	case err != nil:
		// If this fails, the end of the connection indicates the failure.
		_ = connection.Send(toKiln{Failed: messagesocket.Failure(err)}, nil)
	}
	end(err)
	err = errors.Join(err, connection.Close())
	<-received
	return err
}

// receive processes the messages of a VM until the connection ends. It never
// waits for the VM to read messages, so neither side can block the other.
func receive(
	ctx context.Context, connection messagesocket.Connection, hellos chan<- hello, client *client,
) error {
	for first := true; ; first = false {
		packet, err := connection.Receive()
		if err != nil {
			return err
		}
		message, err := messagesocket.Parse[fromKiln](packet)
		switch {
		case err != nil:
			return err
		case message.Failed != nil:
			return fmt.Errorf("Kiln failed: %s", message.Failed.Message)
		case first && message.Hello == nil:
			return errors.New("the first message is not `hello`")
		case first:
			hellos <- *message.Hello
		case message.Hello != nil:
			return errors.New("unexpected second `hello`")
		default:
			if err := client.want(ctx, *message.Want); err != nil {
				return err
			}
		}
	}
}

// converse sends messages to a VM until the context ends.
func (s *Server) converse(
	ctx context.Context, connection messagesocket.Connection, hellos <-chan hello, client *client,
) error {
	var hello hello
	select {
	case hello = <-hellos:
	case <-ctx.Done():
		return nil
	}
	if !slices.Contains(hello.Versions, version) {
		return fmt.Errorf("the protocol versions %v are not supported, only %d", hello.Versions, version)
	}
	image, err := s.Open(ctx, hello.Image)
	if err != nil {
		return err
	}
	if image == nil {
		return fmt.Errorf("the image %q does not exist", hello.Image)
	}
	welcome := welcome{Version: version, DiskBytes: image.source.Size, PieceBytes: image.source.PieceSize}
	if err := connection.Send(toKiln{Welcome: &welcome}, image.cache); err != nil {
		return err
	}
	image.attach(client)
	defer image.detach(client)
	for {
		for _, news := range image.newsFor(client) {
			if err := connection.Send(image.message(news), nil); err != nil {
				return err
			}
		}
		select {
		case <-client.wake:
		case <-ctx.Done():
			return nil
		}
	}
}
