package kiln

import (
	"errors"
	"fmt"
	"net"
	"os"
	"syscall"
	"time"
	"unsafe"
)

const (
	// tapHeaderSize is the size of the virtio header before each frame.
	tapHeaderSize = 12

	// The ioctl requests of /dev/net/tun, from linux/if_tun.h.
	tunSetInterface  = 0x400454ca
	tunSetHeaderSize = 0x400454d8

	// SIOCETHTOOL, ETHTOOL_GLINK and ETHTOOL_GCHANNELS, from linux/sockios.h and
	// linux/ethtool.h.
	socketEthtool      = 0x8946
	ethtoolGetLink     = 0xa
	ethtoolGetChannels = 0x3c

	// tapPatience is the time limit for a device in use to become free, which is
	// the same in Kiln, and tapInterval the time between two attempts to open the
	// device.
	tapPatience = 500 * time.Millisecond
	tapInterval = time.Millisecond

	// The flags for TUNSETIFF.
	tapDevice       = 0x0002
	tapMultiQueue   = 0x0100
	tapNoPacketInfo = 0x1000
	tapVirtioHeader = 0x4000
)

// openTap opens a tap device with this number of queues, and returns a file for
// each of them and the MTU.
//
// If the device is in use, openTap waits for up to tapPatience, for two reasons.
// The kernel closes the files of a killed VM process only at the end of its exit.
// If a VM process forks or starts a program while it closes the device, the new
// process has a copy of the open file until it closes the copy or calls exec.
func openTap(name string, queues int) ([]*os.File, int, error) {
	started := time.Now()
	for {
		files, mtu, err := openUnusedTap(name, queues)
		if !errors.Is(err, syscall.EBUSY) || time.Since(started) >= tapPatience {
			return files, mtu, err
		}
		time.Sleep(tapInterval)
	}
}

// openUnusedTap does the same, but fails with EBUSY at once if the device is in
// use.
func openUnusedTap(name string, queues int) ([]*os.File, int, error) {
	// The kernel would create a missing device, which would not be connected to
	// anything.
	device, err := net.InterfaceByName(name)
	if err != nil {
		return nil, 0, fmt.Errorf("tap device %q: %w", name, err)
	}
	flags := uint16(tapDevice | tapNoPacketInfo | tapVirtioHeader)
	possible, attached, err := queuesOf(name)
	// Before Linux 6.10, the kernel does not report the queues of tap devices. A
	// device that is up then has a link only while a program uses it.
	isUnknown := errors.Is(err, syscall.EOPNOTSUPP)
	switch {
	case possible > 1 && attached > 0, isUnknown && hasLink(name):
		// The kernel would let several VMs share the device.
		return nil, 0, fmt.Errorf("tap device %q: %w", name, syscall.EBUSY)
	case possible > 1, isUnknown:
		flags |= tapMultiQueue
	case queues > 1:
		return nil, 0, oneQueue(name)
	}
	var files []*os.File
	for range queues {
		file, err := openQueue(name, flags)
		if isUnknown && len(files) == 0 && errors.Is(err, syscall.EINVAL) {
			// The kernel refuses a flag that differs from that of the device.
			if queues > 1 {
				return nil, 0, oneQueue(name)
			}
			file, err = openQueue(name, flags&^tapMultiQueue)
		}
		if err != nil {
			for _, file := range files {
				file.Close()
			}
			return nil, 0, fmt.Errorf("tap device %q: %w", name, err)
		}
		files = append(files, file)
	}
	if hasOtherQueues(name, queues) {
		for _, file := range files {
			file.Close()
		}
		return nil, 0, fmt.Errorf("tap device %q: %w", name, syscall.EBUSY)
	}
	return files, device.MTU, nil
}

// hasOtherQueues returns whether a tap device has more queues than the caller has
// attached. Another program may have opened the device at the same time, and the
// kernel would then divide the frames between both.
func hasOtherQueues(name string, own int) bool {
	possible, attached, err := queuesOf(name)
	return err == nil && possible > 1 && int64(attached) > int64(own)
}

// oneQueue returns the error for a device that several queues cannot use.
func oneQueue(name string) error {
	return fmt.Errorf("tap device %q has one queue: it lacks the flag multi_queue", name)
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
// number that programs have attached. The error is EOPNOTSUPP if the kernel does
// not report them.
func queuesOf(name string) (possible, attached uint32, err error) {
	// The fields of struct ethtool_channels. Those before the last of each group
	// are for devices with separate receive and transmit queues.
	channels := struct {
		command      uint32
		_            [3]uint32
		mostCombined uint32
		_            [3]uint32
		combined     uint32
	}{command: ethtoolGetChannels}
	err = askEthtool(name, unsafe.Pointer(&channels))
	return channels.mostCombined, channels.combined, err
}

// hasLink reports whether a network interface has a link. A tap device has one
// while it is up and a file is attached to it.
func hasLink(name string) bool {
	// The fields of struct ethtool_value.
	link := struct{ command, value uint32 }{command: ethtoolGetLink}
	return askEthtool(name, unsafe.Pointer(&link)) == nil && link.value != 0
}

// askEthtool sends a request about a network interface to the kernel, which
// writes the response to the same memory.
func askEthtool(name string, request unsafe.Pointer) error {
	anySocket, err := syscall.Socket(syscall.AF_INET, syscall.SOCK_DGRAM|syscall.SOCK_CLOEXEC, 0)
	if err != nil {
		return err
	}
	defer syscall.Close(anySocket)
	interfaceRequest := struct {
		name [syscall.IFNAMSIZ]byte
		data unsafe.Pointer
		_    [24 - unsafe.Sizeof(uintptr(0))]byte
	}{data: request}
	copy(interfaceRequest.name[:syscall.IFNAMSIZ-1], name)
	return ioctl(anySocket, socketEthtool, unsafe.Pointer(&interfaceRequest))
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
