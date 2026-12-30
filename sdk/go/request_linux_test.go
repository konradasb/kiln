package kiln

import (
	"context"
	"errors"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"syscall"
	"testing"
)

// macOS refuses a connection if the accept queue is full.
func TestLaunchRecognizesABusyProcess(t *testing.T) {
	socket := filepath.Join(scratch(t), "socket")
	listener, err := syscall.Socket(syscall.AF_UNIX, syscall.SOCK_STREAM|syscall.SOCK_CLOEXEC, 0)
	if err != nil {
		t.Fatal(err)
	}
	defer syscall.Close(listener)
	if err := errors.Join(
		syscall.Bind(listener, &syscall.SockaddrUnix{Name: socket}), syscall.Listen(listener, 0),
	); err != nil {
		t.Fatal(err)
	}
	waiting, err := net.Dial("unix", socket)
	if err != nil {
		t.Fatal(err)
	}
	defer waiting.Close()
	_, err = Launch(context.Background(), exec.Command("/nothing"), socket)
	if !errors.Is(err, ErrSocketInUse) {
		t.Errorf("got %v", err)
	}
}

// Kiln responds and closes the connection once it has received a complete
// request. After that, even an empty write fails. This socket reports each
// write separately.
func TestNothingIsWrittenAfterTheEndOfARequest(t *testing.T) {
	address := &net.UnixAddr{Name: filepath.Join(scratch(t), "socket"), Net: "unixpacket"}
	listener, err := net.ListenUnix("unixpacket", address)
	if err != nil {
		t.Fatal(err)
	}
	defer listener.Close()
	conn, err := net.DialUnix("unixpacket", nil, address)
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close()
	receiver, err := listener.Accept()
	if err != nil {
		t.Fatal(err)
	}
	defer receiver.Close()
	sender := fileConn{UnixConn: conn, files: []*os.File{os.Stderr}}
	for _, part := range []string{"with a file", "without"} {
		if count, err := sender.Write([]byte(part)); count != len(part) || err != nil {
			t.Fatal(count, err)
		}
	}
	for _, expected := range []string{"with a file", "without"} {
		received := make([]byte, 32)
		count, err := receiver.Read(received)
		if err != nil || string(received[:count]) != expected {
			t.Fatalf("got %q and %v, want %q", received[:count], err, expected)
		}
	}
}
