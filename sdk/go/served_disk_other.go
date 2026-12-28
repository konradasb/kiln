//go:build !linux

package kiln

import (
	"context"
	"errors"
	"os"
)

// connectToDiskServer fails, because other systems lack the type of the socket.
func connectToDiskServer(
	context.Context, string, *DiskServer,
) (connection, directory *os.File, err error) {
	return nil, nil, errors.ErrUnsupported
}

// connectToBackEnd fails, because VMs only run on Linux.
func connectToBackEnd(context.Context, string) (connection, directory *os.File, err error) {
	return nil, nil, errors.ErrUnsupported
}
