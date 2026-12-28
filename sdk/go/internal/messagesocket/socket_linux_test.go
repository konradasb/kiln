package messagesocket

import (
	"errors"
	"net"
	"os"
	"path/filepath"
	"testing"
	"time"
)

func TestTheLastMessageDoesNotWaitForTheVM(t *testing.T) {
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
	defer vm.Close()
	accepted, err := listener.AcceptUnix()
	if err != nil {
		t.Fatal(err)
	}
	defer accepted.Close()
	socket, err := newSocket(accepted)
	if err != nil {
		t.Fatal(err)
	}
	// The VM reads nothing, so the socket buffer fills up.
	if err := accepted.SetWriteDeadline(time.Now().Add(100 * time.Millisecond)); err != nil {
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
