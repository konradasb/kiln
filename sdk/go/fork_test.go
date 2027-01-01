package kiln

import (
	"bytes"
	"context"
	"errors"
	"io"
	"maps"
	"net"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"syscall"
	"testing"
	"time"
)

// forkable returns a fake Kiln process with a VM that has an overlay in a
// directory. The process answers a fork with this response.
func forkable(
	t *testing.T, directory string, status int, answer string,
) (*Client, func() []fakeRequest) {
	disks := `[{"id":"disk0","path":"/root","overlay":"` + filepath.Join(directory, "web.o.1") +
		`"},{"id":"disk1","path":"/data","temporary_overlay":"` + directory + `"}]`
	createOverlay(t, filepath.Join(directory, "web.o.1"))
	return fakeKiln(t, func(request fakeRequest) (int, string) {
		if strings.HasPrefix(request.line, "GET") {
			return 200, vmDocument(disks)
		}
		return status, strings.ReplaceAll(answer, "THE_VM", vmDocument(disks))
	})
}

func TestTooManyDisksAreRefusedBeforeTheirFilesAreCreated(t *testing.T) {
	disk := `{"id":"disk0","path":"/root","temporary_overlay":"/nothing"}`
	disks := "[" + strings.Repeat(disk+",", maxPassedFiles-1) + disk + "]"
	client, _ := fakeKiln(t, func(fakeRequest) (int, string) { return 200, vmDocument(disks) })
	// The first attempt to create a file would fail.
	_, saved := client.Snapshot(t.Context(), "web", "/nothing/snapshot")
	_, forked := client.Fork(t.Context(), "web", nil)
	for _, err := range []error{saved, forked} {
		if err == nil || !strings.Contains(err.Error(), "no more than 253") {
			t.Errorf("got %v", err)
		}
	}
}

func TestAForkGetsSocketsAndOverlays(t *testing.T) {
	directory := scratch(t)
	client, requests := forkable(t, directory, 201, `{"vm":THE_VM,"children":[
		{"name":"a","process":{"id":8}},
		{"name":"b","problem":{"code":"KILN-E0104","detail":"No.","status":503}}]}`)
	in := func(name string) string { return filepath.Join(directory, name) }
	device, err := os.Create(in("tap"))
	if err != nil {
		t.Fatal(err)
	}
	defer device.Close()
	forks, err := client.Fork(t.Context(), "web", []Child{
		{Name: "a", Socket: in("a.sock"), VsockSocket: in("a.vsock"), Stdout: device,
			Networks: map[string]ChildNetwork{"net0": {
				Device: device, OtherQueues: []*os.File{device}, MTU: 1500, Vhost: []*os.File{device, device},
			}}},
		{Name: "b", Socket: in("b.sock"), VsockSocket: in("b.vsock"), CID: 9,
			Disks: map[string]NewOverlay{"disk0": {Path: in("b.o")}}},
	}, Paused())
	if err != nil {
		t.Fatal(err)
	}
	if forks.VM.Name != "web" || forks.Children[0].Process.ID != 8 || forks.Children[0].Err != nil {
		t.Errorf("got %+v", forks)
	}
	if !errors.Is(forks.Children[1].Err, ErrHostExhausted) {
		t.Error(forks.Children[1].Err)
	}
	// The VM kept its overlay, and child b does not exist.
	if names := directoryNames(t, directory); names != "a.sock a.vsock tap web.o.1 web.o.3" {
		t.Error(names)
	}
	if conn, err := net.Dial("unix", in("a.sock")); err != nil {
		t.Error(err)
	} else {
		conn.Close()
	}

	request := requests()[1]
	if len(request.files) != 21 {
		t.Errorf("got %d files", len(request.files))
	}
	expectJSON(t, strings.ReplaceAll(request.body, directory, "D"), `{
		"disks":{
			"disk0":{"overlay":"D/web.o.2","writable":{"fd":0},"readable":{"fd":1}},
			"disk1":{"temporary_overlay":"D","writable":{"fd":2},"readable":{"fd":3}}},
		"children":[
			{"name":"a","stdout":{"fd":4},"listener":{"fd":5},
				"vsock":{"listener":{"fd":6},"socket":"D/a.vsock"},
				"networks":{"net0":{"device":{"fd":7},"other_queues":[{"fd":8}],"mtu":1500,
					"vhost":[{"fd":9},{"fd":10}]}},
				"disks":{
					"disk0":{"overlay":"D/web.o.3","writable":{"fd":11},"readable":{"fd":12}},
					"disk1":{"temporary_overlay":"D","writable":{"fd":13},"readable":{"fd":14}}}},
			{"name":"b","listener":{"fd":15},
				"vsock":{"listener":{"fd":16},"socket":"D/b.vsock","cid":9},
				"disks":{
					"disk0":{"overlay":"D/b.o","writable":{"fd":17},"readable":{"fd":18}},
					"disk1":{"temporary_overlay":"D","writable":{"fd":19},"readable":{"fd":20}}}}]}`)
	if _, err := request.files[12].Write([]byte("x")); err == nil {
		t.Error("a layer is writable")
	}
	// Both descriptors refer to the same file.
	io.WriteString(request.files[13], "x")
	if content, _ := io.ReadAll(request.files[14]); string(content) != "x" {
		t.Errorf("got %q", content)
	}
}

func TestAForkSendsAbsolutePaths(t *testing.T) {
	directory := scratch(t)
	client, requests := forkable(t, directory, 201,
		`{"vm":THE_VM,"children":[{"name":"a","process":{"id":8}}]}`)
	t.Chdir(directory)
	child := Child{Name: "a", Socket: "a.sock", VsockSocket: "a.vsock",
		Disks: map[string]NewOverlay{"disk0": {Path: "a.o"}, "disk1": {TemporaryDirectory: "."}}}
	if _, err := client.Fork(t.Context(), "web", []Child{child}); err != nil {
		t.Fatal(err)
	}
	body := strings.ReplaceAll(requests()[1].body, directory, "D")
	for _, want := range []string{
		`"socket":"D/a.vsock"`, `"overlay":"D/a.o"`, `"temporary_overlay":"D"`,
	} {
		if !strings.Contains(body, want) {
			t.Errorf("%s is not in %s", want, body)
		}
	}
}

func TestNothingIsLeftOfAForkThatFailed(t *testing.T) {
	directory := scratch(t)
	in := func(name string) string { return filepath.Join(directory, name) }
	client, _ := forkable(t, directory, 404, notFound)
	child := Child{Name: "a", Socket: in("a.sock"), VsockSocket: in("a.vsock")}
	if _, err := client.Fork(t.Context(), "web", []Child{child}); !errors.Is(err, ErrVMNotFound) {
		t.Error(err)
	}
	taken := Child{Name: "b", Socket: in("web.o.1")}
	_, err := client.Fork(t.Context(), "web", []Child{child, taken})
	if !errors.Is(err, os.ErrExist) {
		t.Error(err)
	}
	if names := directoryNames(t, directory); names != "web.o.1" {
		t.Error(names)
	}
}

// Another client has forked the parent between the lost response and the
// question for its overlays.
func TestAForkWithoutAResponseKeepsTheLayersOfTheParent(t *testing.T) {
	directory := scratch(t)
	in := func(name string) string { return filepath.Join(directory, name) }
	createOverlay(t, in("o"))
	disk := `[{"id":"disk0","path":"/root","overlay":"` + in("o") + `"}]`
	client, _ := fakeKiln(t, func(request fakeRequest) (int, string) {
		if strings.HasPrefix(request.line, "GET") {
			return 200, vmDocument(disk)
		}
		// The children must not seem to exist.
		for _, file := range request.files {
			file.Close()
		}
		disk = `[{"id":"disk0","path":"/root","overlay":"` + in("o.9") +
			`","layers":["` + in("o") + `","` + in("o.1") + `"]}]`
		return 0, ""
	})
	child := Child{Name: "a", Socket: in("a.sock")}
	if _, err := client.Fork(t.Context(), "web", []Child{child}); err == nil {
		t.Error("the fork has succeeded")
	}
	if names := directoryNames(t, directory); names != "o o.1" {
		t.Error(names)
	}
}

// The child does not exist after the fork, so another program can start a VM at its
// socket before the cleanup.
func TestAForkWithoutAResponseLeavesTheNewVMAtASocketAlone(t *testing.T) {
	directory := scratch(t)
	in := func(name string) string { return filepath.Join(directory, name) }
	var replaced []*net.UnixListener
	client, _ := fakeKiln(t, func(request fakeRequest) (int, string) {
		if strings.HasPrefix(request.line, "GET") {
			return 200, vmDocument("[]")
		}
		for _, file := range request.files {
			file.Close()
		}
		for _, name := range []string{"a.sock", "a.vsock"} {
			os.Remove(in(name))
			listener, err := net.ListenUnix("unix", &net.UnixAddr{Name: in(name), Net: "unix"})
			if err != nil {
				t.Error(err)
				continue
			}
			replaced = append(replaced, listener)
		}
		return 0, ""
	})
	child := Child{Name: "a", Socket: in("a.sock"), VsockSocket: in("a.vsock")}
	if _, err := client.Fork(t.Context(), "web", []Child{child}); !errors.Is(err, ErrInterrupted) {
		t.Error(err)
	}
	if names := directoryNames(t, directory); names != "a.sock a.vsock" {
		t.Error(names)
	}
	for _, listener := range replaced {
		listener.SetDeadline(time.Now().Add(50 * time.Millisecond))
		// A connection may exist, but it was closed without a request.
		if conn, err := listener.Accept(); err == nil {
			if content, _ := io.ReadAll(conn); len(content) > 0 {
				t.Errorf("got %q", content)
			}
			conn.Close()
		}
		listener.Close()
	}
}

func TestAForkByABusyParentKeepsTheEmptyOverlays(t *testing.T) {
	defer func(patience time.Duration) { cleanupPatience = patience }(cleanupPatience)
	cleanupPatience = 50 * time.Millisecond
	directory := scratch(t)
	in := func(name string) string { return filepath.Join(directory, name) }
	createOverlay(t, in("o"))
	disks := `[{"id":"disk0","path":"/root","overlay":"` + in("o") + `"}]`
	ctx, cancel := context.WithCancel(t.Context())
	isOver := make(chan struct{})
	client, requests := fakeKiln(t, func(request fakeRequest) (int, string) {
		if strings.HasPrefix(request.line, "GET") && ctx.Err() == nil {
			return 200, vmDocument(disks)
		}
		// The parent responds neither to the fork nor to the question for its overlays.
		cancel()
		<-isOver
		return 0, ""
	})
	defer close(isOver)
	child := Child{
		Name: "a", Socket: in("a.sock"), Disks: map[string]NewOverlay{"disk0": {Path: in("a.o")}},
	}
	if _, err := client.Fork(ctx, "web", []Child{child}); !errors.Is(err, context.Canceled) {
		t.Error(err)
	}
	// The parent may continue with this overlay.
	if names := directoryNames(t, directory); names != "o o.1" {
		t.Errorf("got %s after %d requests", names, len(requests()))
	}
}

func TestACancelledForkEndsAllChildren(t *testing.T) {
	defer func(patience time.Duration) { cleanupPatience = patience }(cleanupPatience)
	cleanupPatience = 100 * time.Millisecond
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	isOver := make(chan struct{})
	listeners := make(chan net.Listener, 2)
	client, _ := fakeKiln(t, func(request fakeRequest) (int, string) {
		if strings.HasPrefix(request.line, "GET") && ctx.Err() == nil {
			return 200, vmDocument("[]")
		}
		if !strings.HasPrefix(request.line, "GET") {
			for _, file := range request.files {
				listener, err := net.FileListener(file)
				if err != nil {
					t.Error(err)
					continue
				}
				listeners <- listener
			}
		}
		// The children are created after the end of the request.
		cancel()
		<-isOver
		return 0, ""
	})
	defer close(isOver)
	directory := scratch(t)
	var children []Child
	for _, name := range []string{"a", "b"} {
		children = append(children, Child{Name: name, Socket: filepath.Join(directory, name+".sock")})
	}
	if _, err := client.Fork(ctx, "web", children); !errors.Is(err, context.Canceled) {
		t.Fatal(err)
	}
	for _, child := range children {
		listener := (<-listeners).(*net.UnixListener)
		defer listener.Close()
		listener.SetDeadline(time.Now().Add(time.Second))
		conn, err := listener.Accept()
		if err != nil {
			t.Errorf("%s: %v", child.Name, err)
			continue
		}
		defer conn.Close()
		request, _ := readFakeRequest(t, conn.(*net.UnixConn))
		if request.line != "DELETE /v1/vms/"+child.Name {
			t.Error(request.line)
		}
	}
}

func TestAForkWithAnInvalidResponseEndsTheChildren(t *testing.T) {
	received := make(chan string, 1)
	client, _ := fakeKiln(t, func(request fakeRequest) (int, string) {
		if strings.HasPrefix(request.line, "GET") {
			return 200, vmDocument("[]")
		}
		listener, err := net.FileListener(request.files[0])
		if err != nil {
			t.Error(err)
			return 0, ""
		}
		t.Cleanup(func() { listener.Close() })
		go func() {
			conn, err := listener.Accept()
			if err != nil {
				return
			}
			defer conn.Close()
			request, _ := readFakeRequest(t, conn.(*net.UnixConn))
			received <- request.line
			io.WriteString(conn, "HTTP/1.1 204 No Content\r\n\r\n")
		}()
		return 201, `{"vm":` + vmDocument("[]") + `,"children":[]}`
	})
	directory := scratch(t)
	child := Child{Name: "a", Socket: filepath.Join(directory, "a.sock")}
	_, err := client.Fork(t.Context(), "web", []Child{child})
	if !errors.Is(err, ErrInvalidResponse) {
		t.Error(err)
	}
	select {
	case line := <-received:
		if line != "DELETE /v1/vms/a" {
			t.Error(line)
		}
	default:
		t.Error("the child still exists")
	}
	if names := directoryNames(t, directory); names != "" {
		t.Error(names)
	}
}

func TestAForkNeedsAPlaceForTheOverlayOfAPassedOne(t *testing.T) {
	for _, field := range []string{"overlay", "temporary_overlay"} {
		client, requests := fakeKiln(t, func(fakeRequest) (int, string) {
			return 200, vmDocument(`[{"id":"disk0","path":"/root","` + field + `":"/dev/fd/5"}]`)
		})
		child := Child{Name: "a", Socket: filepath.Join(scratch(t), "a.sock")}
		_, err := client.Fork(t.Context(), "web", []Child{child})
		if err == nil || !strings.Contains(err.Error(), "location of a new one") {
			t.Errorf("%s: got %v", field, err)
		}
		for _, request := range requests() {
			if !strings.HasPrefix(request.line, "GET") {
				t.Errorf("sent %s", request.line)
			}
		}
	}
}

func TestAForkCreatesNoFileBesideOneThatIsNoOverlay(t *testing.T) {
	directory := scratch(t)
	in := func(name string) string { return filepath.Join(directory, name) }
	if err := syscall.Mkfifo(in("pipe"), 0o600); err != nil {
		t.Fatal(err)
	}
	valid := overlayHeader(2)
	contents := map[string][]byte{
		"empty": nil, "short": valid[:4095], "text": bytes.Repeat([]byte("[Unit]\n"), 1000),
		"version": overlayHeader(3), "fields": overlayHeader(1), "state": bytes.Clone(valid),
	}
	contents["fields"][64] = 8
	contents["state"][12] = 4
	for name, content := range contents {
		if err := os.WriteFile(in(name), content, 0o600); err != nil {
			t.Fatal(err)
		}
	}
	names := directoryNames(t, directory)
	for _, name := range append(slices.Collect(maps.Keys(contents)), "pipe", "missing", ".") {
		client, requests := fakeKiln(t, func(fakeRequest) (int, string) {
			return 200, vmDocument(`[{"id":"disk0","path":"/root","overlay":"` + in(name) + `"}]`)
		})
		child := Child{Name: "a", Socket: in("a.sock")}
		_, err := client.Fork(t.Context(), "web", []Child{child})
		if err == nil || !strings.Contains(err.Error(), "specify the location of the new overlay") {
			t.Errorf("%s: got %v", name, err)
		}
		if sent := len(requests()); sent != 1 {
			t.Errorf("%s: %d requests", name, sent)
		}
		if after := directoryNames(t, directory); after != names {
			t.Errorf("%s: got %s", name, after)
		}
	}
	for _, version := range []byte{1, 2} {
		os.WriteFile(in("valid"), overlayHeader(version), 0o600)
		if err := checkOverlay(in("valid")); err != nil {
			t.Errorf("version %d: %v", version, err)
		}
	}
}

func TestAForkRefusesAnOverlayForAnUnknownDisk(t *testing.T) {
	directory := scratch(t)
	client, requests := fakeKiln(t, func(fakeRequest) (int, string) {
		return 200, vmDocument(`[{"id":"plain","path":"/data"}]`)
	})
	for _, disk := range []string{"disk9", "plain"} {
		overlays := map[string]NewOverlay{disk: {Path: filepath.Join(directory, "o")}}
		child := Child{Name: "a", Socket: filepath.Join(directory, "a.sock"), Disks: overlays}
		_, ofChild := client.Fork(t.Context(), "web", []Child{child})
		_, ofParent := client.Fork(t.Context(), "web", nil, WithNewOverlays(overlays))
		for _, err := range []error{ofChild, ofParent} {
			if err == nil || !strings.Contains(err.Error(), "no disk "+disk+" with an overlay") {
				t.Errorf("got %v", err)
			}
		}
	}
	if names := directoryNames(t, directory); names != "" {
		t.Error(names)
	}
	for _, request := range requests() {
		if request.line != "GET /v1/vms/web" {
			t.Errorf("sent %s", request.line)
		}
	}
}
