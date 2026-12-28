package diskserver

import (
	"context"
	"encoding/json"
	"errors"
	"net"
	"os"
	"path/filepath"
	"syscall"
	"testing"
	"time"

	"github.com/konradasb/kiln/sdk/go/internal/fakekiln"
	"github.com/konradasb/kiln/sdk/go/internal/messagesocket"
)

// serveOnSocket serves an image on a socket until the end of the test, and
// returns the path of the socket.
func serveOnSocket(t *testing.T, image *Image) string {
	t.Helper()
	path := filepath.Join(t.TempDir(), "disks.sock")
	listener, err := Listen(path)
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	served := make(chan error, 1)
	go func() { served <- serving(image).Serve(ctx, listener) }()
	t.Cleanup(func() {
		cancel()
		if err := <-served; err != nil {
			t.Error(err)
		}
	})
	return path
}

// open connects to a server as Kiln does, and returns the connection and the
// cache file.
func open(t *testing.T, path string) (*net.UnixConn, *os.File) {
	t.Helper()
	connection, err := net.DialUnix("unixpacket", nil, &net.UnixAddr{Name: path, Net: "unixpacket"})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { connection.Close() })
	if err := connection.SetDeadline(time.Now().Add(fakekiln.Deadline)); err != nil {
		t.Fatal(err)
	}
	if _, err := connection.Write([]byte(helloImage)); err != nil {
		t.Fatal(err)
	}
	packet, control := make([]byte, messagesocket.MaxMessageSize), make([]byte, 100)
	size, controlSize, _, _, err := connection.ReadMsgUnix(packet, control)
	if err != nil {
		t.Fatal(err)
	}
	var message toKiln
	if err := json.Unmarshal(packet[:size], &message); err != nil || message.Welcome == nil {
		t.Fatalf("got %s: %v", packet[:size], err)
	}
	controls, err := syscall.ParseSocketControlMessage(control[:controlSize])
	if err != nil || len(controls) != 1 {
		t.Fatalf("got the control messages %v: %v", controls, err)
	}
	descriptors, err := syscall.ParseUnixRights(&controls[0])
	if err != nil {
		t.Fatal(err)
	}
	file := os.NewFile(uintptr(descriptors[0]), "cache")
	t.Cleanup(func() { file.Close() })
	return connection, file
}

func TestAVMThatReadsNoReportsCannotMakeRequests(t *testing.T) {
	source := numbered(1)
	source.Fetch = func(context.Context, int) ([]byte, error) { return nil, errors.New("the store is gone") }
	connection, _ := open(t, serveOnSocket(t, imageOf(t, source)))
	if err := connection.SetWriteDeadline(time.Now().Add(2 * time.Second)); err != nil {
		t.Fatal(err)
	}
	// The socket buffers can hold some of the requests.
	for range 1_000_000 {
		if _, err := connection.Write([]byte(`{"want":{"position":0,"size":4096}}`)); err != nil {
			if !errors.Is(err, os.ErrDeadlineExceeded) {
				t.Error(err)
			}
			return
		}
	}
	t.Error("the server has accepted all requests")
}
