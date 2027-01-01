package kiln

import (
	"net"
	"syscall"
	"unsafe"
)

const (
	// currentDirectory is AT_FDCWD.
	currentDirectory = -2

	// openSearch is O_SEARCH: the directory is open only for the search of its
	// entries.
	openSearch = 0x40100000

	// noFollow is AT_SYMLINK_NOFOLLOW.
	noFollow = 0x20

	// The system calls that the package syscall does not export.
	callOpenat     = 463
	callFstatat64  = 470
	callReadlinkat = 473

	// solLocal and localPeerCredentials are SOL_LOCAL and LOCAL_PEERCRED.
	solLocal             = 0
	localPeerCredentials = 1
)

// peerCredentials is the struct xucred.
type peerCredentials struct {
	version    uint32
	user       uint32
	groupCount int16
	groups     [16]uint32
}

// openDirectory opens a directory, which is no link, for the search of its
// entries.
func openDirectory(parent int, name string) (int, error) {
	path, err := syscall.BytePtrFromString(name)
	if err != nil {
		return 0, err
	}
	flags := openSearch | syscall.O_NOFOLLOW | syscall.O_CLOEXEC
	file, _, code := syscall.Syscall6(callOpenat, uintptr(parent), uintptr(unsafe.Pointer(path)),
		uintptr(flags), 0, 0, 0)
	if code != 0 {
		return 0, code
	}
	return int(file), nil
}

// statusAt returns the owner of a file, and whether the file is a symbolic link.
func statusAt(directory int, name string) (uint32, bool, error) {
	path, err := syscall.BytePtrFromString(name)
	if err != nil {
		return 0, false, err
	}
	var status syscall.Stat_t
	_, _, code := syscall.Syscall6(callFstatat64, uintptr(directory), uintptr(unsafe.Pointer(path)),
		uintptr(unsafe.Pointer(&status)), noFollow, 0, 0)
	if code != 0 {
		return 0, false, code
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
	size, _, code := syscall.Syscall6(callReadlinkat, uintptr(directory),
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
	var credentials peerCredentials
	var code syscall.Errno
	err = raw.Control(func(socket uintptr) {
		size := uint32(unsafe.Sizeof(credentials))
		_, _, code = syscall.Syscall6(syscall.SYS_GETSOCKOPT, socket, solLocal, localPeerCredentials,
			uintptr(unsafe.Pointer(&credentials)), uintptr(unsafe.Pointer(&size)), 0)
	})
	if err != nil {
		return 0, err
	}
	if code != 0 {
		return 0, code
	}
	return credentials.user, nil
}
