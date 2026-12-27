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

// patience is the time limit for the first message of a VM.
const patience = 10 * time.Second

// Connection is a connection to Kiln.
type Connection interface {
	// Receive waits for a packet. The error is io.EOF after Kiln has closed the
	// connection.
	Receive() ([]byte, error)
	// Send sends a message, with a file if it is not nil.
	Send(message any, file *os.File) error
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
	switch {
	case errors.Is(err, syscall.ECONNRESET):
		return nil, io.EOF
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

// gone converts the errors of a connection that Kiln has closed into io.EOF.
func gone(err error) error {
	if errors.Is(err, syscall.EPIPE) || errors.Is(err, syscall.ECONNRESET) {
		return io.EOF
	}
	return err
}
