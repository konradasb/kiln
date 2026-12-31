package labtests

import (
	"bytes"
	"encoding/binary"
	"fmt"
	"io"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"sync"
	"syscall"
	"time"
	"unsafe"
)

// The ioctl requests of network block devices, from linux/nbd.h.
const (
	nbdSetSocket     = 0xab00
	nbdSetBlockSize  = 0xab01
	nbdServe         = 0xab03
	nbdClearSocket   = 0xab04
	nbdSetBlockCount = 0xab07
	nbdSetFlags      = 0xab0a
)

// The request types of the kernel, and the magic numbers of both sides.
const (
	nbdRequestMagic = 0x25609513
	nbdAnswerMagic  = 0x67446698
	nbdRead         = 0
	nbdWrite        = 1
	nbdDisconnect   = 2
	nbdFlush        = 3
	// nbdFlags declares that the flags are valid, and that the server supports
	// flushes.
	nbdFlags = 1 | 1<<2
)

// diskBlockSize is the block size of the network block devices in these tests.
const diskBlockSize = 4096

// blockDevice is a network block device of the host that this test serves.
type blockDevice struct {
	path string

	mu      sync.Mutex
	content []byte
}

// loadBlockDevices loads the driver for network block devices until the test
// ends. It waits for the devices of other tests.
func (h host) loadBlockDevices(count int) {
	h.Helper()
	lock, err := os.Create(filepath.Join(h.lab, "network-block-devices.lock"))
	h.check(err)
	h.Cleanup(func() { lock.Close() })
	h.check(syscall.Flock(int(lock.Fd()), syscall.LOCK_EX))
	// A test whose process ends with a stuck disk cannot remove the module itself.
	if _, err := os.Stat("/dev/nbd0"); err == nil && !removesBlockDevices() {
		h.Fatal("somebody else uses /dev/nbd0")
	}
	h.command("modprobe", "nbd", fmt.Sprintf("nbds_max=%d", count), "max_part=0")
	h.Cleanup(func() {
		if !removesBlockDevices() {
			h.Error("the module nbd is still there")
		}
	})
}

// removesBlockDevices removes the driver once nobody uses its devices. It
// returns whether this succeeded.
func removesBlockDevices() bool {
	// The host probes a changed device, and keeps it open for a moment.
	for range 250 {
		if exec.Command("modprobe", "--remove", "--quiet", "nbd").Run() == nil {
			return true
		}
		time.Sleep(20 * time.Millisecond)
	}
	return false
}

// command runs a program of the host.
func (h host) command(name string, arguments ...string) {
	h.Helper()
	if output, err := exec.Command(name, arguments...).CombinedOutput(); err != nil {
		h.Fatalf("%s %q: %v: %s", name, arguments, err, output)
	}
}

// serveBlockDevice creates the device with number one and this content, until
// the test ends.
func (h host) serveBlockDevice(number int, content []byte) *blockDevice {
	h.Helper()
	device := &blockDevice{path: fmt.Sprintf("/dev/nbd%d", number), content: bytes.Clone(content)}
	sockets, err := syscall.Socketpair(syscall.AF_UNIX, syscall.SOCK_STREAM|syscall.SOCK_CLOEXEC, 0)
	h.check(err)
	kernels := os.NewFile(uintptr(sockets[0]), "kernel")
	own := os.NewFile(uintptr(sockets[1]), "server")
	server, err := net.FileConn(own)
	own.Close()
	h.check(err)
	file, err := os.OpenFile(device.path, os.O_RDWR, 0)
	h.check(err)
	for _, set := range []struct{ request, value uintptr }{
		{nbdSetSocket, kernels.Fd()},
		{nbdSetBlockSize, diskBlockSize},
		{nbdSetBlockCount, uintptr(len(content) / diskBlockSize)},
		{nbdSetFlags, nbdFlags},
	} {
		h.check(deviceRequest(file, set.request, set.value))
	}

	var serving sync.WaitGroup
	serving.Go(func() {
		blockSignals()
		// The ioctl fails when the connection is closed.
		_ = deviceRequest(file, nbdServe, 0)
		_ = deviceRequest(file, nbdClearSocket, 0)
		file.Close()
		kernels.Close()
	})
	serving.Go(func() {
		if err := device.answer(server); err != nil {
			h.Errorf("%s: %v", device.path, err)
		}
	})
	h.Cleanup(func() {
		server.Close()
		_ = syscall.Shutdown(int(kernels.Fd()), syscall.SHUT_RDWR)
		serving.Wait()
	})
	// The device has its size once the kernel is connected to the server.
	for device.size() != int64(len(content)) {
		h.check(h.ctx.Err())
		time.Sleep(time.Millisecond)
	}
	return device
}

// blockSignals blocks all signals in the thread of a goroutine, and locks the
// goroutine to the thread. The kernel disconnects a device when the thread of
// the ioctl receives a signal, and the Go runtime sends signals to its own
// threads.
func blockSignals() {
	runtime.LockOSThread()
	all := ^uint64(0)
	_, _, _ = syscall.RawSyscall6(syscall.SYS_RT_SIGPROCMASK, 0, uintptr(unsafe.Pointer(&all)), 0, 8, 0, 0)
}

// deviceRequest is an ioctl with a number as its argument.
func deviceRequest(file *os.File, request, value uintptr) error {
	if _, _, err := syscall.Syscall(syscall.SYS_IOCTL, file.Fd(), request, value); err != 0 {
		return err
	}
	return nil
}

// size returns the current size of the device on the host.
func (d *blockDevice) size() int64 {
	file, err := os.Open(d.path)
	if err != nil {
		return 0
	}
	defer file.Close()
	size, _ := file.Seek(0, io.SeekEnd)
	return size
}

// frozen returns the content of the disk.
func (d *blockDevice) frozen() []byte {
	d.mu.Lock()
	defer d.mu.Unlock()
	return bytes.Clone(d.content)
}

// answer serves the requests of the kernel until the connection is closed.
func (d *blockDevice) answer(connection io.ReadWriter) error {
	for {
		var request [28]byte
		if _, err := io.ReadFull(connection, request[:]); err != nil {
			return nil
		}
		if magic := binary.BigEndian.Uint32(request[:]); magic != nbdRequestMagic {
			return fmt.Errorf("invalid magic number %x", magic)
		}
		kind := binary.BigEndian.Uint16(request[6:])
		offset := binary.BigEndian.Uint64(request[16:])
		size := uint64(binary.BigEndian.Uint32(request[24:]))

		answer := binary.BigEndian.AppendUint32(nil, nbdAnswerMagic)
		answer = append(answer, 0, 0, 0, 0)
		answer = append(answer, request[8:16]...)
		var err error
		d.mu.Lock()
		switch kind {
		case nbdRead:
			answer = append(answer, d.content[offset:offset+size]...)
		case nbdWrite:
			_, err = io.ReadFull(connection, d.content[offset:offset+size])
		case nbdFlush:
			// Written data is visible immediately.
		case nbdDisconnect:
			err = io.EOF
		default:
			d.mu.Unlock()
			return fmt.Errorf("unknown request type %d", kind)
		}
		d.mu.Unlock()
		if err != nil {
			return nil
		}
		if _, err := connection.Write(answer); err != nil {
			return nil
		}
	}
}
