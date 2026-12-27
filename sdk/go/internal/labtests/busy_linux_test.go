package labtests

import (
	"context"
	"net"
	"path/filepath"
	"syscall"
	"testing"
	"time"

	"github.com/konradasb/kiln/sdk/go"
)

func TestABusySocketIsNotTakenForNone(t *testing.T) {
	// Listeners of the net package have a longer accept queue than this test can
	// fill.
	socket := filepath.Join(t.TempDir(), "socket")
	listener, err := syscall.Socket(syscall.AF_UNIX, syscall.SOCK_STREAM|syscall.SOCK_CLOEXEC, 0)
	if err != nil {
		t.Fatal(err)
	}
	defer syscall.Close(listener)
	if err := syscall.Bind(listener, &syscall.SockaddrUnix{Name: socket}); err != nil {
		t.Fatal(err)
	}
	if err := syscall.Listen(listener, 0); err != nil {
		t.Fatal(err)
	}
	first, err := net.Dial("unix", socket)
	if err != nil {
		t.Fatal(err)
	}
	defer first.Close()

	ctx, cancel := context.WithTimeout(t.Context(), 100*time.Millisecond)
	defer cancel()
	_, err = kiln.NewClient(socket).VMs(ctx)
	if err != context.DeadlineExceeded {
		t.Errorf("got %v", err)
	}
}
