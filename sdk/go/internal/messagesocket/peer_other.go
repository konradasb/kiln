//go:build !linux

package messagesocket

import "net"

// peerOf is implemented only on Linux, because Kiln runs only there.
func peerOf(*net.UnixConn) (int32, error) {
	return invisible, nil
}
