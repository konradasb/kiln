package messagesocket

import (
	"context"
	"errors"
	"log/slog"
	"net"
	"slices"
	"sync"
	"syscall"
	"time"
)

// pause is the delay before another accept, if the host lacks resources for a
// connection.
const pause = 100 * time.Millisecond

// shortages contains the errors of an accept that can succeed later.
var shortages = []syscall.Errno{syscall.EMFILE, syscall.ENFILE, syscall.ENOBUFS, syscall.ENOMEM}

// Listen creates a socket for connections from Kiln.
func Listen(path string) (*net.UnixListener, error) {
	return net.ListenUnix("unixpacket", &net.UnixAddr{Name: path, Net: "unixpacket"})
}

// refusal is the answer to a connection beyond the limit. It is valid in both
// protocols.
const refusal = `{"failed":{"message":"this process has too many connections to the server"}}`

// errTooMany is the logged error for such a connection.
var errTooMany = errors.New("its process has too many connections")

// Acceptor serves the connections to a listener.
type Acceptor struct {
	// Serve serves a connection, and closes it.
	Serve func(context.Context, *net.UnixConn) error
	// Limit is the maximum number of concurrent connections of a process.
	Limit int
	// Failure is the message with which errors of Serve are logged.
	Failure string
	// Log receives these errors. Nil means [slog.Default].
	Log *slog.Logger
}

// Accept calls Serve in a new goroutine for every connection until the context
// ends. It then closes the listener, and returns after all calls have returned.
// It shortens the logged errors, because they can contain text from a VM.
func (a Acceptor) Accept(ctx context.Context, listener *net.UnixListener) error {
	log := a.Log
	if log == nil {
		log = slog.Default()
	}
	processes := processes{limit: a.Limit}
	refusals := refusals{log: func(omitted int) {
		if omitted == 0 {
			log.Error(a.Failure, "error", errTooMany)
		} else {
			log.Error(a.Failure, "error", errTooMany, "omitted", omitted)
		}
	}}
	defer refusals.close()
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
		case slices.ContainsFunc(shortages, func(shortage syscall.Errno) bool { return errors.Is(err, shortage) }):
			log.Error("cannot accept the connection of a VM", "error", err)
			time.Sleep(pause)
		case err != nil:
			listener.Close()
			return err
		default:
			process, err := peerOf(connection)
			if err != nil {
				log.Error(a.Failure, "error", err)
				connection.Close()
				continue
			}
			if !processes.enter(process) {
				// The buffer of a new connection has space for this message.
				_, _ = connection.Write([]byte(refusal))
				refusals.add()
				connection.Close()
				continue
			}
			connections.Go(func() {
				defer processes.leave(process)
				if err := a.Serve(ctx, connection); err != nil {
					log.Error(a.Failure, "error", Shorten(err))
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
