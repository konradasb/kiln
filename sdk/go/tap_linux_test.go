package kiln

import (
	"errors"
	"os"
	"runtime"
	"syscall"
	"testing"
	"time"
)

// createTap creates a persistent tap device in a new network namespace, which
// this test enters.
func createTap(t *testing.T, name string, flags uint16) {
	t.Helper()
	// Only this thread uses the namespace. It stays locked until the goroutine
	// exits, so it is never reused.
	runtime.LockOSThread()
	if err := syscall.Unshare(syscall.CLONE_NEWNET); err != nil {
		t.Skipf("needs root: %v", err)
	}
	// The kernel creates a missing device.
	file, err := openQueue(name, tapDevice|tapNoPacketInfo|tapVirtioHeader|flags)
	if errors.Is(err, os.ErrNotExist) {
		t.Skipf("needs tap devices: %v", err)
	}
	if err != nil {
		t.Fatal(err)
	}
	defer file.Close()
	const setPersistent = 0x400454cb
	err = withDescriptors([]*os.File{file}, nil, func(descriptors []int) error {
		_, _, errno := syscall.Syscall(
			syscall.SYS_IOCTL, uintptr(descriptors[0]), setPersistent, 1)
		if errno != 0 {
			return errno
		}
		return nil
	})
	if err != nil {
		t.Fatal(err)
	}
}

func closeAll(files []*os.File) {
	for _, file := range files {
		file.Close()
	}
}

func TestATapDeviceInUseIsAwaited(t *testing.T) {
	createTap(t, "kiln-busy", 0)
	held, _, err := openTap("kiln-busy", 1)
	if err != nil {
		t.Fatal(err)
	}
	if _, _, err := openTap("kiln-busy", 1); !errors.Is(err, syscall.EBUSY) {
		t.Errorf("got %v", err)
	}
	time.AfterFunc(200*time.Millisecond, func() { closeAll(held) })
	files, mtu, err := openTap("kiln-busy", 1)
	if err != nil || mtu != 1500 {
		t.Errorf("got %d, %v", mtu, err)
	}
	closeAll(files)
}

func TestTheQueuesOfAnotherProgramAreDetected(t *testing.T) {
	createTap(t, "kiln-shared", tapMultiQueue)
	if _, _, err := queuesOf("kiln-shared"); errors.Is(err, syscall.EOPNOTSUPP) {
		t.Skip("needs Linux 6.10")
	}
	files, _, err := openTap("kiln-shared", 2)
	if err != nil {
		t.Fatal(err)
	}
	defer closeAll(files)
	if hasOtherQueues("kiln-shared", 2) {
		t.Error("the queues of the caller count as those of another program")
	}
	other, err := openQueue("kiln-shared", tapDevice|tapNoPacketInfo|tapVirtioHeader|tapMultiQueue)
	if err != nil {
		t.Fatal(err)
	}
	defer other.Close()
	if !hasOtherQueues("kiln-shared", 2) {
		t.Error("the queue of another program is not detected")
	}
}
