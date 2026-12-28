package messagesocket

import (
	"errors"
	"net"
	"syscall"
)

// peerOf returns the ID of the process that created a connection.
func peerOf(connection *net.UnixConn) (int32, error) {
	raw, err := connection.SyscallConn()
	if err != nil {
		return 0, err
	}
	var peer *syscall.Ucred
	var failure error
	err = raw.Control(func(descriptor uintptr) {
		peer, failure = syscall.GetsockoptUcred(int(descriptor), syscall.SOL_SOCKET, syscall.SO_PEERCRED)
	})
	if err := errors.Join(err, failure); err != nil {
		return 0, err
	}
	return peer.Pid, nil
}
