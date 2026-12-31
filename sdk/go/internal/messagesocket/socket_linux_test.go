package messagesocket

import (
	"errors"
	"net"
	"os"
	"path/filepath"
	"testing"
	"time"
)

// connected returns the end of a VM, that of the server, and the latter as a
// Connection.
func connected(t *testing.T) (*net.UnixConn, *net.UnixConn, Connection) {
	t.Helper()
	path := filepath.Join(t.TempDir(), "kiln.sock")
	listener, err := Listen(path)
	if err != nil {
		t.Fatal(err)
	}
	defer listener.Close()
	vm, err := net.DialUnix("unixpacket", nil, &net.UnixAddr{Name: path, Net: "unixpacket"})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { vm.Close() })
	accepted, err := listener.AcceptUnix()
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { accepted.Close() })
	socket, err := newSocket(accepted)
	if err != nil {
		t.Fatal(err)
	}
	return vm, accepted, socket
}

func TestTheLastMessageDoesNotWaitForTheVM(t *testing.T) {
	_, accepted, socket := connected(t)
	// The VM reads nothing, so the socket buffer fills up.
	err := accepted.SetWriteDeadline(time.Now().Add(100 * time.Millisecond))
	if err != nil {
		t.Fatal(err)
	}
	for err == nil {
		err = socket.Send("ready", nil)
	}
	started := time.Now()
	if err := socket.SendLast("failed"); !errors.Is(err, os.ErrDeadlineExceeded) {
		t.Errorf("got the error %v", err)
	}
	if time := time.Since(started); time < farewell || time > 5*farewell {
		t.Errorf("the message took %v", time)
	}
}

func TestTheLastMessageOfAVMArrivesAfterAReset(t *testing.T) {
	vm, _, socket := connected(t)
	// The VM closes the connection without reading this message.
	if err := socket.Send("ready", nil); err != nil {
		t.Fatal(err)
	}
	if _, err := vm.Write([]byte("failed")); err != nil {
		t.Fatal(err)
	}
	vm.Close()
	if packet, err := socket.Receive(); err != nil || string(packet) != "failed" {
		t.Errorf("got %q and the error %v", packet, err)
	}
	if _, err := socket.Receive(); !errors.Is(err, ErrClosed) {
		t.Errorf("got the error %v", err)
	}
}
