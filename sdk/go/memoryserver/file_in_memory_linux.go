package memoryserver

import (
	"fmt"
	"os"
	"runtime"
	"syscall"
	"unsafe"
)

// closeOnExec is MFD_CLOEXEC from linux/memfd.h, which prevents child processes
// from inheriting the file.
const closeOnExec = 1

// memfdCreate is the number of the system call, which the package syscall
// lacks.
var memfdCreate = map[string]uintptr{"amd64": 319, "arm64": 279}

// fileInMemory creates an anonymous file in memory with this content.
func fileInMemory(data []byte) (*os.File, error) {
	number, known := memfdCreate[runtime.GOARCH]
	if !known {
		return nil, fmt.Errorf("Kiln does not run on %s", runtime.GOARCH)
	}
	name, err := syscall.BytePtrFromString("kiln-memory")
	if err != nil {
		return nil, err
	}
	descriptor, _, errno := syscall.Syscall(number, uintptr(unsafe.Pointer(name)), closeOnExec, 0)
	if errno != 0 {
		return nil, os.NewSyscallError("memfd_create", errno)
	}
	file := os.NewFile(descriptor, "kiln-memory")
	if _, err := file.Write(data); err != nil {
		file.Close()
		return nil, err
	}
	return file, nil
}
