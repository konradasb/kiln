package kiln

import (
	"context"
	"errors"
	"net"
	"os"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
)

func TestADiskIsAddedWithAConnectionToItsServer(t *testing.T) {
	directory := scratch(t)
	path := filepath.Join(directory, "server")
	listener, err := net.ListenUnix("unixpacket", &net.UnixAddr{Name: path, Net: "unixpacket"})
	if err != nil {
		t.Fatal(err)
	}
	defer listener.Close()
	go func() {
		conn, err := listener.Accept()
		if err != nil {
			t.Error(err)
			return
		}
		defer conn.Close()
		message := make([]byte, 1000)
		size, err := conn.Read(message)
		if want := `{"hello":{"versions":[1],"image":"debian"}}`; string(message[:size]) != want {
			t.Errorf("got %q, %v", message[:size], err)
		}
		if _, err := conn.Write([]byte("answer")); err != nil {
			t.Error(err)
		}
	}()
	client, requests := fakeKiln(t, func(fakeRequest) (int, string) { return 201, vmDocument("[]") })
	disk := Disk{
		ID: "data", Path: path, Overlay: filepath.Join(directory, "overlay"),
		Server: &DiskServer{Image: "debian"},
	}
	if _, err := client.AddDisk(t.Context(), "web", disk); err != nil {
		t.Fatal(err)
	}
	request := requests()[0]
	expectJSON(t, strings.ReplaceAll(request.body, directory, "D"), `{
		"disk":{"id":"data","path":"D/server","overlay":"D/overlay","server":{"image":"debian"}},
		"image":{"fd":0},"server_directory":{"fd":1},
		"overlay":{"writable":{"fd":2},"readable":{"fd":3}}}`)

	// Kiln refuses a blocking socket. The answer is unread.
	raw, err := request.files[0].SyscallConn()
	if err != nil {
		t.Fatal(err)
	}
	err = raw.Control(func(descriptor uintptr) {
		flags, _, _ := syscall.Syscall(syscall.SYS_FCNTL, descriptor, syscall.F_GETFL, 0)
		if flags&syscall.O_NONBLOCK == 0 {
			t.Error("the socket is blocking")
		}
		answer := make([]byte, 100)
		size, _, err := syscall.Recvfrom(int(descriptor), answer, 0)
		if err != nil || string(answer[:size]) != "answer" {
			t.Errorf("got %q, %v", answer[:max(size, 0)], err)
		}
	})
	if err != nil {
		t.Error(err)
	}
	passed, err := request.files[1].Stat()
	if err != nil {
		t.Fatal(err)
	}
	if status, err := os.Stat(directory); err != nil || !os.SameFile(passed, status) {
		t.Errorf("the second file is not the directory: %v", err)
	}
}

func TestAVhostUserDeviceIsAddedWithAConnectionToItsBackEnd(t *testing.T) {
	directory := scratch(t)
	path := filepath.Join(directory, "socket")
	listener, err := net.Listen("unix", path)
	if err != nil {
		t.Fatal(err)
	}
	defer listener.Close()
	client, requests := fakeKiln(t, func(fakeRequest) (int, string) { return 201, vmDocument("[]") })
	device := VhostUser{Type: VhostUserBlock, Socket: path}
	if _, err := client.AddVhostUser(t.Context(), "web", device); err != nil {
		t.Fatal(err)
	}
	request := requests()[len(requests())-1]
	if request.line != "PUT /v1/vms/web/vhost-user/vhost0" || len(request.files) != 2 {
		t.Fatal(request.line, len(request.files))
	}
	expectJSON(t, strings.ReplaceAll(request.body, directory, "D"), `{
		"vhost_user":{"id":"vhost0","type":"block","socket":"D/socket"},
		"connection":{"fd":0},"directory":{"fd":1}}`)
	raw, err := request.files[0].SyscallConn()
	if err != nil {
		t.Fatal(err)
	}
	err = raw.Control(func(descriptor uintptr) {
		flags, _, _ := syscall.Syscall(syscall.SYS_FCNTL, descriptor, syscall.F_GETFL, 0)
		if flags&syscall.O_NONBLOCK == 0 {
			t.Error("the socket is blocking")
		}
	})
	if err != nil {
		t.Error(err)
	}
	passed, err := request.files[1].Stat()
	if err != nil {
		t.Fatal(err)
	}
	if status, err := os.Stat(directory); err != nil || !os.SameFile(passed, status) {
		t.Errorf("the second file is not the directory: %v", err)
	}
	if err := client.RemoveVhostUser(t.Context(), "web", "vhost0"); err != nil {
		t.Error(err)
	}
	device.Socket += ".none"
	if _, err := client.AddVhostUser(t.Context(), "web", device); !errors.Is(err, os.ErrNotExist) {
		t.Error(err)
	}
}

func TestASilentDiskServerIsReported(t *testing.T) {
	directory := scratch(t)
	path := filepath.Join(directory, "server")
	listener, err := net.ListenUnix("unixpacket", &net.UnixAddr{Name: path, Net: "unixpacket"})
	if err != nil {
		t.Fatal(err)
	}
	defer listener.Close()
	client, requests := fakeKiln(t, func(fakeRequest) (int, string) { return 201, vmDocument("[]") })
	disk := Disk{
		ID: "data", Path: path, Overlay: filepath.Join(directory, "overlay"),
		Server: &DiskServer{Image: "debian", TimeoutMS: 20},
	}
	if _, err := client.AddDisk(t.Context(), "web", disk); !errors.Is(err, os.ErrDeadlineExceeded) {
		t.Error(err)
	}
	cancelled, cancel := context.WithCancel(t.Context())
	cancel()
	disk.Server.TimeoutMS = 0
	if _, err := client.AddDisk(cancelled, "web", disk); !errors.Is(err, context.Canceled) {
		t.Error(err)
	}
	if names := directoryNames(t, directory); names != "server" || len(requests()) != 0 {
		t.Error(names, requests())
	}
}
