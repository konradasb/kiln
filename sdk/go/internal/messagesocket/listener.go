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

	"github.com/konradasb/kiln/sdk/go/internal/limitedlog"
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

// tooMany is the logged error for such a connection.
const tooMany = "its process has too many connections"

// Acceptor serves the connections to a listener.
type Acceptor struct {
	// Serve serves a connection, and closes it.
	Serve func(context.Context, *net.UnixConn) error
	// Limit is the maximum number of concurrent connections of a process.
	Limit int
	// Failure is the message with which errors of Serve are logged.
	Failure string
	// Log receives these errors, at a limited rate. Nil means [slog.Default].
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
	// Many failures of one kind do not hide those of another.
	limited := func(message string) *limitedlog.Log[string] {
		return &limitedlog.Log[string]{Write: func(failure string, omitted int) {
			if omitted == 0 {
				log.Error(message, "error", failure)
			} else {
				log.Error(message, "error", failure, "omitted", omitted)
			}
		}}
	}
	refusals, failures := limited(a.Failure), limited(a.Failure)
	// These are the connections that the host had no resources to accept.
	shortfalls := limited("cannot accept the connection of a VM")
	defer refusals.Close()
	defer failures.Close()
	defer shortfalls.Close()
	processes := processes{limit: a.Limit}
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
			shortfalls.Add(err.Error())
			time.Sleep(pause)
		case err != nil:
			listener.Close()
			return err
		default:
			process, err := peerOf(connection)
			if err != nil {
				failures.Add(err.Error())
				connection.Close()
				continue
			}
			if !processes.enter(process) {
				// The buffer of a new connection has space for this message.
				_, _ = connection.Write([]byte(refusal))
				refusals.Add(tooMany)
				connection.Close()
				continue
			}
			connections.Go(func() {
				defer processes.leave(process)
				if err := a.Serve(ctx, connection); err != nil {
					failures.Add(Shorten(err))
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
