package messagesocket

import (
	"context"
	"errors"
	"log/slog"
	"net"
	"sync"
	"syscall"
	"time"
)

const (
	// farewell is the time limit for the last message to a VM.
	farewell = time.Second
	// pauseWithoutFiles is the delay before another accept after this process has
	// reached its limit for open files.
	pauseWithoutFiles = 100 * time.Millisecond
)

// Listen creates a socket for connections from Kiln.
func Listen(path string) (*net.UnixListener, error) {
	return net.ListenUnix("unixpacket", &net.UnixAddr{Name: path, Net: "unixpacket"})
}

// Accept calls serve in a new goroutine for every connection until the context
// ends. It then closes the listener, and returns after all calls have returned.
// It logs their errors with this message. A nil log means [slog.Default].
func Accept(
	ctx context.Context, listener *net.UnixListener, log *slog.Logger, message string,
	serve func(context.Context, *net.UnixConn) error,
) error {
	if log == nil {
		log = slog.Default()
	}
	var connections sync.WaitGroup
	defer connections.Wait()
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	stop := context.AfterFunc(ctx, func() { listener.Close() })
	defer stop()
	for {
		connection, err := listener.AcceptUnix()
		switch {
		case ctx.Err() != nil:
			if err == nil {
				connection.Close()
			}
			return nil
		case errors.Is(err, syscall.EMFILE) || errors.Is(err, syscall.ENFILE):
			log.Error("cannot accept the connection of a VM", "error", err)
			time.Sleep(pauseWithoutFiles)
		case err != nil:
			listener.Close()
			return err
		default:
			connections.Go(func() {
				if err := serve(ctx, connection); err != nil {
					log.Error(message, "error", err)
				}
			})
		}
	}
}

// Converse calls serve with the connection to a VM. A suspended Kiln process
// does not read messages. It does not block the shutdown, because sending has a
// time limit once the context ends.
func Converse(ctx context.Context, connection *net.UnixConn, serve func(Connection) error) error {
	socket, err := newSocket(connection)
	if err != nil {
		connection.Close()
		return err
	}
	stop := context.AfterFunc(ctx, func() {
		_ = connection.SetWriteDeadline(time.Now().Add(farewell))
	})
	defer stop()
	return serve(socket)
}
