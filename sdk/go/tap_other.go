//go:build !linux

package kiln

import (
	"errors"
	"os"
)

// openTap fails, because only Linux has tap devices with a virtio header.
func openTap(string, int) ([]*os.File, int, error) {
	return nil, 0, errors.ErrUnsupported
}
