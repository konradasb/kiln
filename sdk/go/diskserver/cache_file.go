package diskserver

import (
	"errors"
	"fmt"
	"os"
	"sync/atomic"
)

// errCacheLost is the error of an image whose cache file is damaged.
var errCacheLost = errors.New(
	"the host has lost writes to the cache file: stop all VMs that use the file, and remove it")

// cacheFile is the cache file of an image. It remembers whether the host has
// lost data of the file.
//
// The kernel writes the file to the storage some time after a piece has been
// stored. If this fails, the kernel treats the data as written, and can drop it
// from memory at any time. A guest then reads zeros or old data in its place,
// without an error. The kernel reports the failure only once for each open file.
type cacheFile struct {
	*os.File
	lost atomic.Bool
}

// write writes a piece at this position. It also fails if the host has lost an
// earlier one.
func (f *cacheFile) write(content []byte, position int64) error {
	if _, err := f.WriteAt(content, position); err != nil {
		return err
	}
	return f.check()
}

// check returns an error if the host has lost data of the file, also in all
// later calls.
func (f *cacheFile) check() error {
	err := checkWriteBack(f.File)
	if err != nil {
		f.lost.Store(true)
	}
	switch {
	case !f.lost.Load():
		return nil
	case err != nil:
		return fmt.Errorf("%w (%w)", errCacheLost, err)
	default:
		return errCacheLost
	}
}
