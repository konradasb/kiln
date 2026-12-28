package readonly

import (
	"errors"
	"fmt"
	"os"
	"syscall"
)

// reopen uses /proc, which also works for files without a path.
func reopen(file *os.File) (*os.File, error) {
	raw, err := file.SyscallConn()
	if err != nil {
		return nil, err
	}
	var reopened *os.File
	var failure error
	err = raw.Control(func(descriptor uintptr) {
		reopened, failure = os.Open(fmt.Sprintf("/proc/self/fd/%d", descriptor))
	})
	return reopened, errors.Join(err, failure)
}

// IsWritable returns whether the descriptor of a file allows writing.
func IsWritable(file *os.File) (bool, error) {
	raw, err := file.SyscallConn()
	if err != nil {
		return false, err
	}
	var flags uintptr
	var errno syscall.Errno
	err = raw.Control(func(descriptor uintptr) {
		flags, _, errno = syscall.Syscall(syscall.SYS_FCNTL, descriptor, syscall.F_GETFL, 0)
	})
	switch {
	case err != nil:
		return false, err
	case errno != 0:
		return false, os.NewSyscallError("fcntl", errno)
	default:
		return flags&syscall.O_ACCMODE != syscall.O_RDONLY, nil
	}
}
