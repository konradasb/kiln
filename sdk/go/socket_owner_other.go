//go:build !linux && !darwin

package kiln

import (
	"net"
	"syscall"
)

// Kiln does not run on this system, so a client here has only remote VMs. These
// functions refuse a local socket.

const currentDirectory = -1

func openDirectory(int, string) (int, error) { return 0, syscall.ENOSYS }

func statusAt(int, string) (uint32, bool, error) { return 0, false, syscall.ENOSYS }

func readLinkAt(int, string) (string, error) { return "", syscall.ENOSYS }

func userOfPeer(*net.UnixConn) (uint32, error) { return 0, syscall.ENOSYS }
