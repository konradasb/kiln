package kiln

import (
	"context"
	"errors"
	"fmt"
	"net"
	"strings"
	"time"
)

const (
	// portInterval is the delay before another attempt to connect to a closed
	// port.
	portInterval = 2 * time.Millisecond

	// remotePortInterval is the same delay for a VM on another host, where each
	// attempt needs a TLS handshake.
	remotePortInterval = 20 * time.Millisecond

	// maxGuestAnswerSize is the maximum length of the response.
	maxGuestAnswerSize = 256
)

// ErrPortClosed means that the guest is running, but no program listens on the
// port.
var ErrPortClosed = errors.New("kiln: no program in the guest listens on the port")

// DialGuest connects to a vsock port of a guest through its [Vsock.Socket].
//
// DialGuest retries until a program in the guest listens on the port or the
// context ends. In the latter case, the error matches that of the context, and
// also [ErrPortClosed] if the guest is running. The context does not apply to
// the established connection. For a VM on another host, use [Client.DialGuest].
func DialGuest(ctx context.Context, socket string, port uint32) (*net.UnixConn, error) {
	conn, err := vsockAt(socket).dial(ctx, port)
	if err != nil {
		return nil, err
	}
	return conn.(*net.UnixConn), nil
}

// guestVsock is the access to the vsock of a guest.
type guestVsock struct {
	// open opens a connection for the request of a port.
	open func(context.Context) (net.Conn, error)

	// interval is the delay before another attempt to connect to a closed port.
	interval time.Duration
}

// vsockAt returns the access through a [Vsock.Socket].
func vsockAt(socket string) guestVsock {
	return guestVsock{interval: portInterval, open: func(ctx context.Context) (net.Conn, error) {
		conn, err := dialUnix(ctx, socket)
		if err != nil {
			return nil, err
		}
		return conn, nil
	}}
}

// dial connects to a port, and retries while the port is closed.
func (v guestVsock) dial(ctx context.Context, port uint32) (net.Conn, error) {
	isClosed := false
	for {
		conn, err := v.dialOnce(ctx, port)
		switch {
		case err == nil:
			return conn, nil
		case errors.Is(err, ErrPortClosed):
			isClosed = true
		case isClosed && ctx.Err() != nil:
			return nil, fmt.Errorf("%w: %d: %w", ErrPortClosed, port, context.Cause(ctx))
		default:
			return nil, err
		}
		select {
		case <-ctx.Done():
		case <-time.After(v.interval):
		}
	}
}

// dialOnce makes one attempt to connect to a port.
func (v guestVsock) dialOnce(ctx context.Context, port uint32) (net.Conn, error) {
	conn, err := v.open(ctx)
	if err != nil {
		return nil, err
	}
	// The guest responds only after its driver has started.
	stop := context.AfterFunc(ctx, func() { conn.Close() })
	// The process can refuse the connection before it reads the request.
	_, err = fmt.Fprintf(requestConn{conn}, "connect %d\n", port)
	var answer string
	if err == nil {
		answer, err = readShortLine(conn)
	}
	if !stop() {
		return nil, context.Cause(ctx)
	}
	if err != nil {
		conn.Close()
		return nil, fmt.Errorf("%w: %w", ErrInterrupted, err)
	}
	if answer == "connected" {
		return conn, nil
	}
	conn.Close()
	reason, _ := strings.CutPrefix(answer, "refused ")
	if reason == "port-closed" {
		return nil, ErrPortClosed
	}
	return nil, fmt.Errorf("kiln: the connection to port %d of the guest was refused: %s",
		port, reason)
}

// readShortLine reads exactly one line, because the following bytes belong to
// the connection with the guest.
func readShortLine(conn net.Conn) (string, error) {
	var line []byte
	next := make([]byte, 1)
	for len(line) < maxGuestAnswerSize {
		if _, err := conn.Read(next); err != nil {
			return "", err
		}
		if next[0] == '\n' {
			break
		}
		line = append(line, next[0])
	}
	return string(line), nil
}
