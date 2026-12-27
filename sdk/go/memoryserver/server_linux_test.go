package memoryserver

import (
	"bytes"
	"context"
	"encoding/json"
	"io"
	"log/slog"
	"net"
	"os"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/konradasb/kiln/sdk/go/internal/fakekiln"
	"github.com/konradasb/kiln/sdk/go/internal/messagesocket"
)

// dial connects to a server as Kiln does.
func dial(t *testing.T, path string) *net.UnixConn {
	t.Helper()
	connection, err := net.DialUnix("unixpacket", nil, &net.UnixAddr{Name: path, Net: "unixpacket"})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { connection.Close() })
	if err := connection.SetDeadline(time.Now().Add(fakekiln.Deadline)); err != nil {
		t.Fatal(err)
	}
	return connection
}

// say sends a message on a connection.
func say(t *testing.T, connection *net.UnixConn, message string) {
	t.Helper()
	if _, err := connection.Write([]byte(message)); err != nil {
		t.Fatal(err)
	}
}

// hear waits for a message on a connection, and for the file that is sent with
// it.
func hear(t *testing.T, connection *net.UnixConn) (toKiln, *os.File) {
	t.Helper()
	packet, control := make([]byte, messagesocket.MaxMessageSize), make([]byte, 100)
	size, controlSize, _, _, err := connection.ReadMsgUnix(packet, control)
	if err != nil {
		t.Fatal(err)
	}
	var message toKiln
	if err := json.Unmarshal(packet[:size], &message); err != nil {
		t.Fatal(err)
	}
	if controlSize == 0 {
		return message, nil
	}
	controls, err := syscall.ParseSocketControlMessage(control[:controlSize])
	if err != nil {
		t.Fatal(err)
	}
	descriptors, err := syscall.ParseUnixRights(&controls[0])
	if err != nil {
		t.Fatal(err)
	}
	file := os.NewFile(uintptr(descriptors[0]), "")
	t.Cleanup(func() { file.Close() })
	return message, file
}

const helloOfTwoPages = `{"hello":{"versions":[1],"snapshot":"5f","memory_bytes":8192,"window":64}}`

func TestVMsAreServedOnASocket(t *testing.T) {
	path := filepath.Join(t.TempDir(), "memory.sock")
	listener, err := Listen(path)
	if err != nil {
		t.Fatal(err)
	}
	var log bytes.Buffer
	server := serving(numbered(2))
	server.Log = slog.New(slog.NewTextHandler(&log, nil))
	ctx, cancel := context.WithCancel(t.Context())
	served := make(chan error, 1)
	go func() { served <- server.Serve(ctx, listener) }()

	first, second := dial(t, path), dial(t, path)
	for _, connection := range []*net.UnixConn{first, second} {
		say(t, connection, helloOfTwoPages)
		if message, _ := hear(t, connection); message.Welcome == nil {
			t.Fatalf("got %+v", message)
		}
		say(t, connection, `{"want":{"position":4096,"size":4096}}`)
		message, file := hear(t, connection)
		if message.Provide == nil || file == nil {
			t.Fatalf("got %+v", message)
		}
		data := make([]byte, pageSize)
		if _, err := file.ReadAt(data, message.Provide.Offset); err != nil || !bytes.Equal(data, page(1)) {
			t.Errorf("the file has other data: %v", err)
		}
	}
	// The end of one connection neither ends the others nor is reported.
	if err := first.CloseWrite(); err != nil {
		t.Fatal(err)
	}
	if _, err := first.Read(make([]byte, 1)); err != io.EOF {
		t.Errorf("the server has not closed the connection: %v", err)
	}
	first.Close()
	say(t, second, `{"want":{"position":0,"size":4096}}`)
	if message, _ := hear(t, second); message.Provide == nil {
		t.Errorf("got %+v", message)
	}

	cancel()
	if message, _ := hear(t, second); message.Failed == nil {
		t.Errorf("got %+v", message)
	}
	if _, err := second.Read(make([]byte, 1)); err != io.EOF {
		t.Errorf("the connection is still open: %v", err)
	}
	if err := <-served; err != nil {
		t.Error(err)
	}
	if _, err := os.Stat(path); !os.IsNotExist(err) {
		t.Errorf("the socket still exists: %v", err)
	}
	if lines := strings.Count(log.String(), "\n"); lines != 1 {
		t.Errorf("the log has %d lines: %s", lines, &log)
	}
}

func TestAMessageThatIsTooLongIsRefused(t *testing.T) {
	path := filepath.Join(t.TempDir(), "memory.sock")
	listener, err := Listen(path)
	if err != nil {
		t.Fatal(err)
	}
	defer listener.Close()
	connection := dial(t, path)
	accepted, err := listener.AcceptUnix()
	if err != nil {
		t.Fatal(err)
	}
	say(t, connection, `{"hello":"`+strings.Repeat("o", messagesocket.MaxMessageSize)+`"}`)
	err = serving(numbered(2)).ServeConnection(t.Context(), accepted)
	if err == nil || err.Error() != "the message is too long" {
		t.Error(err)
	}
}

func TestAVMThatTakesNoMessagesDoesNotKeepAServer(t *testing.T) {
	path := filepath.Join(t.TempDir(), "memory.sock")
	listener, err := Listen(path)
	if err != nil {
		t.Fatal(err)
	}
	// The socket buffer cannot hold this many messages. Every second chunk is
	// zeros.
	memory := numbered(100_000)
	telling := make(chan struct{})
	memory.IsZero = func(index int) bool {
		if index == 0 {
			close(telling)
		}
		return index%2 == 0
	}
	ctx, cancel := context.WithCancel(t.Context())
	served := make(chan error, 1)
	server := serving(memory)
	server.Log = slog.New(slog.DiscardHandler)
	go func() { served <- server.Serve(ctx, listener) }()
	connection := dial(t, path)
	say(t, connection, `{"hello":{"versions":[1],"memory_bytes":409600000,"window":64}}`)
	<-telling
	cancel()
	select {
	case err := <-served:
		if err != nil {
			t.Error(err)
		}
	case <-time.After(fakekiln.Deadline):
		t.Fatal("the server did not finish")
	}
}
