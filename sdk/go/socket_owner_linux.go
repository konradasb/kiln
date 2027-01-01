package kiln

import (
	"net"
	"syscall"
	"unsafe"
)

// currentDirectory is AT_FDCWD.
const currentDirectory = -100

// openDirectory opens a directory, which is no link, for the search of its
// entries.
func openDirectory(parent int, name string) (int, error) {
	return syscall.Openat(parent, name,
		openPath|syscall.O_DIRECTORY|syscall.O_NOFOLLOW|syscall.O_CLOEXEC, 0)
}

// statusAt returns the owner of a file, and whether the file is a symbolic link.
func statusAt(directory int, name string) (uint32, bool, error) {
	// The package syscall does not export fstatat on all architectures.
	file, err := syscall.Openat(directory, name, openPath|syscall.O_NOFOLLOW|syscall.O_CLOEXEC, 0)
	if err != nil {
		return 0, false, err
	}
	defer syscall.Close(file)
	var status syscall.Stat_t
	if err := syscall.Fstat(file, &status); err != nil {
		return 0, false, err
	}
	return status.Uid, status.Mode&syscall.S_IFMT == syscall.S_IFLNK, nil
}

// readLinkAt returns the target of a symbolic link.
func readLinkAt(directory int, name string) (string, error) {
	path, err := syscall.BytePtrFromString(name)
	if err != nil {
		return "", err
	}
	target := make([]byte, maxPathSize)
	size, _, code := syscall.Syscall6(syscall.SYS_READLINKAT, uintptr(directory),
		uintptr(unsafe.Pointer(path)), uintptr(unsafe.Pointer(&target[0])), uintptr(len(target)), 0, 0)
	if code != 0 {
		return "", code
	}
	return string(target[:size]), nil
}

// userOfPeer returns the user of the process at the other end of a connection.
func userOfPeer(conn *net.UnixConn) (uint32, error) {
	raw, err := conn.SyscallConn()
	if err != nil {
		return 0, err
	}
	var credentials *syscall.Ucred
	var failure error
	err = raw.Control(func(socket uintptr) {
		credentials, failure = syscall.GetsockoptUcred(int(socket), syscall.SOL_SOCKET,
			syscall.SO_PEERCRED)
	})
	if err == nil {
		err = failure
	}
	if err != nil {
		return 0, err
	}
	return credentials.Uid, nil
}
