package kiln

import (
	"context"
	"errors"
	"fmt"
	"io"
	"net"
	"os"
	"sync"
	"time"
)

const (
	// serverInterval is the delay before another attempt to connect to a server
	// that does not listen yet.
	serverInterval = 20 * time.Millisecond

	// closePatience is the time limit for the end of the data when a connection
	// is closed.
	closePatience = 10 * time.Second
)

// Dial connects to a TCP port on the loopback address of the guest. The guest
// needs no network card, but its loopback interface must be up.
//
// Dial waits until the agent is ready and a program listens on the port, up to
// the time limit of [WithPatience] or the end of the context. If the port is
// still closed then, the error matches [ErrPortClosed]. It matches
// [ErrAgentTooOld] if the agent does not support connections. The context does
// not apply to the established connection.
//
// An [net/http.Transport] can use Dial for its DialContext:
//
//	DialContext: func(ctx context.Context, _, _ string) (net.Conn, error) {
//		return agent.Dial(ctx, 8080)
//	},
func (a *Agent) Dial(ctx context.Context, port uint16) (*GuestConn, error) {
	ctx, cancel := context.WithTimeout(ctx, a.patience)
	defer cancel()
	isClosed := false
	for {
		conn, err := a.dialOnce(ctx, port)
		switch {
		case err == nil:
			return conn, nil
		case errors.Is(err, ErrPortClosed) && errors.As(err, new(*AgentError)):
			isClosed = true
		case isClosed && ctx.Err() != nil:
			return nil, fmt.Errorf("%w: TCP port %d: %w", ErrPortClosed, port, context.Cause(ctx))
		default:
			return nil, err
		}
		select {
		case <-ctx.Done():
		case <-time.After(serverInterval):
		}
	}
}

// dialOnce makes one attempt to connect to a server.
func (a *Agent) dialOnce(ctx context.Context, port uint16) (*GuestConn, error) {
	conn, err := a.vsock.dial(ctx, agentPort)
	if err != nil {
		return nil, fmt.Errorf("kiln: cannot connect to the guest agent: %w", err)
	}
	stop := context.AfterFunc(ctx, func() { conn.Close() })
	err = requestServer(conn, port)
	if !stop() {
		return nil, context.Cause(ctx)
	}
	if err != nil {
		conn.Close()
		return nil, err
	}
	return &GuestConn{conn: conn, port: port}, nil
}

// requestServer asks the agent for a connection to a server.
func requestServer(conn net.Conn, port uint16) error {
	request := agentRequest{Connect: &connectToPort{Port: port}}
	if err := writeDocument(conn, messageRequest, request); err != nil {
		return fmt.Errorf("%w: %w", ErrAgentProtocol, err)
	}
	kind, content, err := readMessage(conn)
	if err != nil {
		return err
	}
	switch kind {
	case messageConnected:
		return nil
	case messageRefused:
		err := refusalOf(content)
		if refusal, ok := err.(*AgentError); ok && refusal.Reason == "invalid-request" {
			return fmt.Errorf("kiln: the guest agent is too old: connections to a port require "+
				"a newer kiln-agent [%w]", ErrAgentTooOld)
		}
		return err
	default:
		return strayMessage(kind)
	}
}

// GuestConn is a connection to a TCP server in a guest, from [Agent.Dial].
//
// [GuestConn.CloseWrite] ends the data for the server, which can still respond.
// [GuestConn.Close] ends it as well. If the connection breaks before that, the
// server gets an error instead of the end of the data. Likewise, a read returns
// [io.EOF] only if the server has sent all its data. If the server has reset the
// connection, the error matches [syscall.ECONNRESET].
type GuestConn struct {
	conn net.Conn
	port uint16

	reading sync.Mutex
	// received is the received part of the next message.
	received []byte
	// content is the content of the last message that the caller has not read yet.
	content []byte
	// readError is the result of all further reads.
	readError error

	writing sync.Mutex
	// unsent is the rest of a message, after a write that exceeded its deadline.
	unsent []byte
	// isEnded is whether the caller has ended the data.
	isEnded bool
}

var _ net.Conn = (*GuestConn)(nil)

// Read reads data of the server.
func (c *GuestConn) Read(buffer []byte) (int, error) {
	c.reading.Lock()
	defer c.reading.Unlock()
	if len(buffer) == 0 {
		return 0, nil
	}
	for len(c.content) == 0 {
		if c.readError != nil {
			return 0, c.readError
		}
		kind, content, err := c.receive()
		if errors.Is(err, os.ErrDeadlineExceeded) {
			// The next call continues.
			return 0, err
		}
		if err == nil {
			err = resultOf(kind, content)
		}
		c.content, c.readError = content, err
		if err != nil {
			c.content = nil
		}
	}
	count := copy(buffer, c.content)
	c.content = c.content[count:]
	return count, nil
}

// resultOf returns the error that a message means for a reader, if any.
func resultOf(kind messageKind, content []byte) error {
	switch {
	case kind == messageOutput && len(content) == 0:
		return io.EOF
	case kind == messageOutput:
		return nil
	case kind == messageRefused:
		return refusalOf(content)
	default:
		return strayMessage(kind)
	}
}

// receive reads the next message. It keeps the received part if it exceeds the
// deadline.
func (c *GuestConn) receive() (messageKind, []byte, error) {
	if err := c.fill(messageHeaderSize); err != nil {
		return 0, nil, err
	}
	size, err := contentSize(c.received)
	if err != nil {
		return 0, nil, err
	}
	if err := c.fill(messageHeaderSize + size); err != nil {
		return 0, nil, err
	}
	message := c.received
	c.received = nil
	return messageKind(message[0]), message[messageHeaderSize:], nil
}

// fill reads until the message has this size.
func (c *GuestConn) fill(size int) error {
	if len(c.received) >= size {
		return nil
	}
	missing := make([]byte, size-len(c.received))
	count, err := io.ReadFull(c.conn, missing)
	c.received = append(c.received, missing[:count]...)
	if err == io.EOF {
		err = io.ErrUnexpectedEOF
	}
	return err
}

// Write writes data for the server.
func (c *GuestConn) Write(bytes []byte) (int, error) {
	c.writing.Lock()
	defer c.writing.Unlock()
	if c.isEnded {
		return 0, net.ErrClosed
	}
	written := 0
	for written < len(bytes) {
		// An earlier write may have exceeded its deadline within a message.
		if err := c.flush(); err != nil {
			return written, err
		}
		content := bytes[written:min(len(bytes), written+maxContentSize)]
		c.unsent = messageOf(messageInput, content)
		size := len(c.unsent)
		err := c.flush()
		if err != nil && len(c.unsent) == size {
			c.unsent = nil
			return written, err
		}
		written += len(content)
		if err != nil {
			return written, err
		}
	}
	return written, nil
}

// flush sends the rest of a message.
func (c *GuestConn) flush() error {
	if len(c.unsent) == 0 {
		return nil
	}
	count, err := c.conn.Write(c.unsent)
	c.unsent = c.unsent[count:]
	return err
}

// CloseWrite ends the data for the server, which can still respond.
func (c *GuestConn) CloseWrite() error {
	c.writing.Lock()
	defer c.writing.Unlock()
	return c.end()
}

// end ends the data for the server.
func (c *GuestConn) end() error {
	if !c.isEnded {
		c.isEnded = true
		c.unsent = append(c.unsent, messageOf(messageInput, nil)...)
	}
	return c.flush()
}

// Close closes the connection. It waits up to ten seconds if the server is slow
// to accept the data. If another goroutine is writing, the server gets an error
// instead of the end of the data.
func (c *GuestConn) Close() error {
	if c.writing.TryLock() {
		if c.conn.SetWriteDeadline(time.Now().Add(closePatience)) == nil {
			_ = c.end()
		}
		c.writing.Unlock()
	}
	return c.conn.Close()
}

// LocalAddr returns the address of the connection to Kiln.
func (c *GuestConn) LocalAddr() net.Addr {
	return c.conn.LocalAddr()
}

// RemoteAddr returns the address of the server in the guest.
func (c *GuestConn) RemoteAddr() net.Addr {
	return &net.TCPAddr{IP: net.IPv4(127, 0, 0, 1), Port: int(c.port)}
}

// SetDeadline sets the deadline of reads and writes.
func (c *GuestConn) SetDeadline(deadline time.Time) error {
	return c.conn.SetDeadline(deadline)
}

// SetReadDeadline sets the deadline of reads. No data is lost if a read exceeds
// it.
func (c *GuestConn) SetReadDeadline(deadline time.Time) error {
	return c.conn.SetReadDeadline(deadline)
}

// SetWriteDeadline sets the deadline of writes. After a write exceeded it, a
// connection to a VM on another host accepts no further data.
func (c *GuestConn) SetWriteDeadline(deadline time.Time) error {
	return c.conn.SetWriteDeadline(deadline)
}
