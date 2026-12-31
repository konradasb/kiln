package memoryserver

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"syscall"
	"testing"
)

func TestAVMCannotChangeTheFileOfAChunk(t *testing.T) {
	content, err := os.CreateTemp(t.TempDir(), "")
	if err != nil {
		t.Fatal(err)
	}
	defer content.Close()
	// This is the mode of a file from memfd_create.
	if err := errors.Join(content.Truncate(2*pageSize), content.Chmod(0o777)); err != nil {
		t.Fatal(err)
	}
	memory := numbered(2)
	memory.Fetch = func(_ context.Context, index int) (Chunk, error) {
		return File(content, int64(index)*pageSize, nil), nil
	}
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
	served := make(chan error, 1)
	go func() { served <- serving(memory).ServeConnection(t.Context(), accepted) }()
	say(t, connection, helloOfTwoPages)
	hear(t, connection)
	say(t, connection, `{"want":{"position":4096,"size":4096}}`)
	message, file := hear(t, connection)
	if message.Provide == nil || message.Provide.Offset != pageSize {
		t.Fatalf("got %+v", message)
	}
	if _, err := file.WriteAt([]byte{1}, 0); !errors.Is(err, syscall.EBADF) {
		t.Errorf("a write returned %v", err)
	}
	if status, err := file.Stat(); err != nil || status.Mode().Perm() != 0o755 {
		t.Errorf("got %v, %v", status, err)
	}
	connection.Close()
	if err := <-served; err != nil {
		t.Error(err)
	}
}
