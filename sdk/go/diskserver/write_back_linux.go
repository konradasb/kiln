//go:build !arm

package diskserver

import (
	"errors"
	"math"
	"os"
	"syscall"
)

// waitBefore is SYNC_FILE_RANGE_WAIT_BEFORE.
const waitBefore = 1

// checkWriteBack returns the error of an earlier write-back that this open file
// has not reported yet. It neither starts a write nor waits for one.
func checkWriteBack(file *os.File) error {
	raw, err := file.SyscallConn()
	if err != nil {
		return err
	}
	var failure error
	err = raw.Control(func(descriptor uintptr) {
		// The kernel waits only for the pages in the range, and then checks the whole
		// file. No file contains this byte.
		failure = syscall.SyncFileRange(int(descriptor), math.MaxInt64-1, 1, waitBefore)
	})
	return errors.Join(err, os.NewSyscallError("sync_file_range", failure))
}
