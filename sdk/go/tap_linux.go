package kiln

import (
	"fmt"
	"net"
	"os"
	"syscall"
	"unsafe"
)

const (
	// tapHeaderSize is the size of the virtio header before each frame.
	tapHeaderSize = 12

	// The ioctl requests of /dev/net/tun, from linux/if_tun.h.
	tunSetInterface  = 0x400454ca
	tunSetHeaderSize = 0x400454d8

	// SIOCETHTOOL and ETHTOOL_GCHANNELS, from linux/sockios.h and linux/ethtool.h.
	socketEthtool      = 0x8946
	ethtoolGetChannels = 0x3c

	// The flags for TUNSETIFF.
	tapDevice       = 0x0002
	tapMultiQueue   = 0x0100
	tapNoPacketInfo = 0x1000
	tapVirtioHeader = 0x4000
)

// openTap opens a tap device with this number of queues, and returns a file for
// each of them and the MTU.
func openTap(name string, queues int) ([]*os.File, int, error) {
	// The kernel would create a missing device, which would not be connected to
	// anything.
	device, err := net.InterfaceByName(name)
	if err != nil {
		return nil, 0, fmt.Errorf("tap device %q: %w", name, err)
	}
	flags := uint16(tapDevice | tapNoPacketInfo | tapVirtioHeader)
	possible, attached := queuesOf(name)
	switch {
	case possible > 1 && attached > 0:
		// The kernel would let several VMs share the device.
		return nil, 0, fmt.Errorf("tap device %q: %w", name, syscall.EBUSY)
	case possible > 1:
		flags |= tapMultiQueue
	case queues > 1:
		return nil, 0, fmt.Errorf("tap device %q has one queue: it lacks the flag multi_queue", name)
	}
	var files []*os.File
	for range queues {
		file, err := openQueue(name, flags)
		if err != nil {
			for _, file := range files {
				file.Close()
			}
			return nil, 0, fmt.Errorf("tap device %q: %w", name, err)
		}
		files = append(files, file)
	}
	return files, device.MTU, nil
}

// openQueue returns a new file that is attached to a tap device.
func openQueue(name string, flags uint16) (*os.File, error) {
	file, err := os.OpenFile("/dev/net/tun", os.O_RDWR|syscall.O_NONBLOCK, 0)
	if err != nil {
		return nil, err
	}
	// The argument is a struct ifreq: a null-terminated name, flags, and space for
	// the fields of other requests.
	var interfaceRequest struct {
		name  [syscall.IFNAMSIZ]byte
		flags uint16
		_     [22]byte
	}
	copy(interfaceRequest.name[:syscall.IFNAMSIZ-1], name)
	interfaceRequest.flags = flags
	headerSize := int32(tapHeaderSize)
	err = withDescriptors([]*os.File{file}, nil, func(descriptors []int) error {
		err := ioctl(descriptors[0], tunSetInterface, unsafe.Pointer(&interfaceRequest))
		if err != nil {
			return err
		}
		return ioctl(descriptors[0], tunSetHeaderSize, unsafe.Pointer(&headerSize))
	})
	if err != nil {
		file.Close()
		return nil, err
	}
	return file, nil
}

// queuesOf returns the number of queues that a tap device can have, and the
// number that programs have attached. Both are zero if the kernel does not
// report them, as for other interfaces.
func queuesOf(name string) (possible, attached uint32) {
	anySocket, err := syscall.Socket(syscall.AF_INET, syscall.SOCK_DGRAM|syscall.SOCK_CLOEXEC, 0)
	if err != nil {
		return 0, 0
	}
	defer syscall.Close(anySocket)
	// The fields of struct ethtool_channels. Those before the last of each group
	// are for devices with separate receive and transmit queues.
	channels := struct {
		command      uint32
		_            [3]uint32
		mostCombined uint32
		_            [3]uint32
		combined     uint32
	}{command: ethtoolGetChannels}
	interfaceRequest := struct {
		name [syscall.IFNAMSIZ]byte
		data unsafe.Pointer
		_    [24 - unsafe.Sizeof(uintptr(0))]byte
	}{data: unsafe.Pointer(&channels)}
	copy(interfaceRequest.name[:syscall.IFNAMSIZ-1], name)
	if ioctl(anySocket, socketEthtool, unsafe.Pointer(&interfaceRequest)) != nil {
		return 0, 0
	}
	return channels.mostCombined, channels.combined
}

// ioctl performs an ioctl system call on a file.
func ioctl(descriptor int, request uintptr, argument unsafe.Pointer) error {
	_, _, errno := syscall.Syscall(
		syscall.SYS_IOCTL, uintptr(descriptor), request, uintptr(argument))
	if errno != 0 {
		return errno
	}
	return nil
}
