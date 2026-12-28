// Package fakekiln contains the client end of a connection, for tests of the
// servers.
package fakekiln

import (
	"encoding/json"
	"fmt"
	"os"
	"sync"
	"testing"
	"time"

	"github.com/konradasb/kiln/sdk/go/internal/messagesocket"
)

// Deadline is the maximum time that a test waits.
const Deadline = 10 * time.Second

// Kiln is the client end of a connection to a server under test, which sends
// messages of this type.
type Kiln[Message any] struct {
	t        *testing.T
	observe  func(Message, *os.File) error
	toServer chan []byte
	toKiln   chan Message
	closed   chan struct{}
	close    sync.Once
	// result receives the return value of the server.
	result chan error
}

// Connect makes a server serve a VM that has not sent a message. Observe is
// called with every message and the file that is sent with it.
func Connect[Message any](
	t *testing.T, observe func(Message, *os.File) error, serve func(messagesocket.Connection) error,
) *Kiln[Message] {
	kiln := &Kiln[Message]{
		t: t, observe: observe,
		toServer: make(chan []byte, 100), toKiln: make(chan Message, 100),
		closed: make(chan struct{}), result: make(chan error, 1),
	}
	go func() { kiln.result <- serve(kiln) }()
	return kiln
}

// Receive passes the messages of the VM to the server, and then waits until the
// VM disconnects.
func (k *Kiln[Message]) Receive() ([]byte, error) {
	select {
	case packet, open := <-k.toServer:
		if !open {
			return nil, messagesocket.ErrClosed
		}
		return packet, nil
	case <-k.closed:
		return nil, os.ErrClosed
	}
}

// Send records a message of the server.
func (k *Kiln[Message]) Send(message any, file *os.File) error {
	packet, err := json.Marshal(message)
	if err != nil {
		return err
	}
	var received Message
	if err := json.Unmarshal(packet, &received); err != nil {
		return err
	}
	if err := k.observe(received, file); err != nil {
		return err
	}
	k.toKiln <- received
	return nil
}

// SendLast records the final message of the server.
func (k *Kiln[Message]) SendLast(message any) error {
	return k.Send(message, nil)
}

// Close closes the connection for the server.
func (k *Kiln[Message]) Close() error {
	k.close.Do(func() { close(k.closed) })
	return nil
}

// Disconnect closes the connection for the VM.
func (k *Kiln[Message]) Disconnect() {
	close(k.toServer)
}

// Say sends a message to the server.
func (k *Kiln[Message]) Say(format string, arguments ...any) {
	k.toServer <- fmt.Appendf(nil, format, arguments...)
}

// Want reports that a vCPU waits for a range.
func (k *Kiln[Message]) Want(position, size int64) {
	k.Say(`{"want":{"position":%d,"size":%d}}`, position, size)
}

// Hear waits for a message from the server.
func (k *Kiln[Message]) Hear() Message {
	k.t.Helper()
	select {
	case message := <-k.toKiln:
		return message
	case <-time.After(Deadline):
		k.t.Fatal("the server sent no message")
		panic("unreachable")
	}
}

// HearNothing checks that the server sends no message.
func (k *Kiln[Message]) HearNothing() {
	k.t.Helper()
	select {
	case message := <-k.toKiln:
		k.t.Fatalf("unexpected message %+v", message)
	case <-time.After(20 * time.Millisecond):
	}
}

// End waits until the server has finished with the VM, and returns its error.
func (k *Kiln[Message]) End() error {
	k.t.Helper()
	select {
	case err := <-k.result:
		return err
	case <-time.After(Deadline):
		k.t.Fatal("the server did not finish")
		panic("unreachable")
	}
}
