// Package messagesocket exchanges JSON messages with Kiln over a Unix socket
// that preserves message boundaries. The memory server and the disk server use
// it.
package messagesocket

import (
	"encoding/json"
	"errors"
	"io"
	"net"
	"os"
	"syscall"
	"time"
)

const (
	// patience is the time limit for the first message of a VM.
	patience = 10 * time.Second
	// farewell is the time limit for the last message to a VM.
	farewell = time.Second
)

// ErrClosed is the error of a connection that Kiln has closed. It differs from
// io.EOF, which a function of the caller can return if its store fails.
var ErrClosed = errors.New("Kiln has closed the connection")

// Connection is a connection to Kiln.
type Connection interface {
	// Receive waits for a packet. The error is ErrClosed after Kiln has closed the
	// connection.
	Receive() ([]byte, error)
	// Send sends a message, with a file if it is not nil.
	Send(message any, file *os.File) error
	// SendLast sends the final message, if Kiln receives it soon.
	SendLast(message any) error
	io.Closer
}

// socket is a connection over a Unix socket.
type socket struct {
	*net.UnixConn
	buffer []byte
}

// newSocket creates a connection with a time limit for the first packet.
func newSocket(connection *net.UnixConn) (Connection, error) {
	if err := connection.SetReadDeadline(time.Now().Add(patience)); err != nil {
		return nil, err
	}
	// The additional byte detects packets that are too long.
	return &socket{UnixConn: connection, buffer: make([]byte, MaxMessageSize+1)}, nil
}

func (s *socket) Receive() ([]byte, error) {
	size, _, _, _, err := s.ReadMsgUnix(s.buffer, nil)
	if errors.Is(err, syscall.ECONNRESET) {
		// Linux reports once that Kiln has not read all messages of the server. The last
		// messages of Kiln follow.
		size, _, _, _, err = s.ReadMsgUnix(s.buffer, nil)
	}
	switch {
	case errors.Is(err, io.EOF) || errors.Is(err, syscall.ECONNRESET):
		return nil, ErrClosed
	case err != nil:
		return nil, err
	case size > MaxMessageSize:
		return nil, errors.New("the message is too long")
	}
	// Only the first packet has a time limit.
	if err := s.SetReadDeadline(time.Time{}); err != nil {
		return nil, err
	}
	return append([]byte(nil), s.buffer[:size]...), nil
}

func (s *socket) Send(message any, file *os.File) error {
	packet, err := json.Marshal(message)
	if err != nil {
		return err
	}
	if file == nil {
		_, _, err = s.WriteMsgUnix(packet, nil, nil)
		return gone(err)
	}
	raw, err := file.SyscallConn()
	if err != nil {
		return err
	}
	var failure error
	err = raw.Control(func(descriptor uintptr) {
		_, _, failure = s.WriteMsgUnix(packet, syscall.UnixRights(int(descriptor)), nil)
	})
	return errors.Join(err, gone(failure))
}

func (s *socket) SendLast(message any) error {
	if err := s.SetWriteDeadline(time.Now().Add(farewell)); err != nil {
		return err
	}
	return s.Send(message, nil)
}

// gone converts the errors of a connection that Kiln has closed into ErrClosed.
func gone(err error) error {
	if errors.Is(err, syscall.EPIPE) || errors.Is(err, syscall.ECONNRESET) {
		return ErrClosed
	}
	return err
}
