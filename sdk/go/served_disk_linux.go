package kiln

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"os"
	"path/filepath"
	"syscall"
	"time"
)

const (
	// diskServerVersion is the version of the protocol of disk servers, which
	// docs/disk-server-protocol.md describes.
	diskServerVersion = 1

	// defaultDiskTimeout applies if DiskServer.TimeoutMS is zero.
	defaultDiskTimeout = time.Minute

	// openPath is O_PATH, which package syscall lacks.
	openPath = 0x200000
)

// connectToDiskServer requests an image from the disk server at a path, and
// waits until the server has answered. It returns the connection with the unread
// answer, and the directory of the socket.
//
// The process of a running VM can neither open the socket nor wait for the
// answer.
func connectToDiskServer(
	ctx context.Context, path string, server *DiskServer,
) (connection, directory *os.File, err error) {
	timeout := defaultDiskTimeout
	if server.TimeoutMS > 0 {
		timeout = time.Duration(server.TimeoutMS) * time.Millisecond
	}
	late := fmt.Errorf("the disk server at %s did not answer within %v: %w",
		path, timeout, os.ErrDeadlineExceeded)
	ctx, cancel := context.WithTimeoutCause(ctx, timeout, late)
	defer cancel()
	// Kiln requires a non-blocking socket, as package net creates it.
	var dialer net.Dialer
	dialed, err := dialer.DialContext(ctx, "unixpacket", path)
	if err != nil {
		return nil, nil, err
	}
	defer dialed.Close()
	socket := dialed.(*net.UnixConn)
	if err := greetDiskServer(ctx, socket, server.Image); err != nil {
		return nil, nil, err
	}
	return filesOfSocket(socket, path)
}

// connectToBackEnd connects to the back end of a vhost-user device. It returns
// the connection and the directory of the socket.
func connectToBackEnd(
	ctx context.Context, path string,
) (connection, directory *os.File, err error) {
	var dialer net.Dialer
	dialed, err := dialer.DialContext(ctx, "unix", path)
	if err != nil {
		return nil, nil, err
	}
	defer dialed.Close()
	return filesOfSocket(dialed.(*net.UnixConn), path)
}

// filesOfSocket returns a second descriptor of a connection, and the directory
// of the socket at this path.
func filesOfSocket(
	socket *net.UnixConn, path string,
) (connection, directory *os.File, err error) {
	// The access to the socket does not require the permission to list its
	// directory.
	directory, err = os.OpenFile(filepath.Dir(path), openPath|syscall.O_DIRECTORY, 0)
	if err != nil {
		return nil, nil, err
	}
	connection, err = socket.File()
	if err != nil {
		return nil, nil, errors.Join(err, directory.Close())
	}
	return connection, directory, nil
}

// greetDiskServer sends the first message to a disk server, and waits until an
// answer has arrived. It does not read the answer.
func greetDiskServer(ctx context.Context, socket *net.UnixConn, image string) error {
	type hello struct {
		Versions []int  `json:"versions"`
		Image    string `json:"image"`
	}
	message, err := json.Marshal(map[string]hello{
		"hello": {Versions: []int{diskServerVersion}, Image: image},
	})
	if err != nil {
		return err
	}
	if _, err := socket.Write(message); err != nil {
		return err
	}
	stop := context.AfterFunc(ctx, func() { _ = socket.SetReadDeadline(time.Now()) })
	defer stop()
	raw, err := socket.SyscallConn()
	if err != nil {
		return err
	}
	err = raw.Read(func(descriptor uintptr) bool {
		_, _, err := syscall.Recvfrom(int(descriptor), make([]byte, 1), syscall.MSG_PEEK)
		// Any other error is for Kiln, like an answer.
		return err != syscall.EAGAIN
	})
	if err != nil && ctx.Err() != nil {
		return context.Cause(ctx)
	}
	return err
}
