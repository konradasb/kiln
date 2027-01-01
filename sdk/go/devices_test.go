package kiln

import (
	"errors"
	"io/fs"
	"os"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
)

func TestADiskIsAddedWithItsFiles(t *testing.T) {
	directory := scratch(t)
	in := func(name string) string { return filepath.Join(directory, name) }
	os.WriteFile(in("image"), []byte("image"), 0o400)
	client, requests := fakeKiln(t, func(fakeRequest) (int, string) {
		return 201, vmDocument(`[{"id":"disk0","path":"/root"}]`)
	})
	disk := Disk{Path: in("image"), Overlay: in("overlay")}
	for range 2 {
		// The second disk has the overlay of the first one.
		if _, err := client.AddDisk(t.Context(), "web", disk); err != nil {
			t.Fatal(err)
		}
		os.WriteFile(in("overlay"), []byte("written"), 0)
	}
	first, second := requests()[1], requests()[3]
	if first.line != "PUT /v1/vms/web/disks/disk1" {
		t.Error(first.line)
	}
	expectJSON(t, strings.ReplaceAll(first.body, directory, "D"), `{
		"disk":{"id":"disk1","path":"D/image","overlay":"D/overlay"},"image":{"fd":0},
		"overlay":{"writable":{"fd":1},"readable":{"fd":2}}}`)
	if _, err := first.files[0].Write([]byte("x")); err == nil {
		t.Error("the image is writable")
	}
	content := make([]byte, 7)
	if _, err := second.files[2].Read(content); err != nil || string(content) != "written" {
		t.Errorf("got %q, %v", content, err)
	}
}

func TestAMergedLayerIsSentAsAReadOnlyFile(t *testing.T) {
	merged := filepath.Join(scratch(t), "merged")
	os.WriteFile(merged, []byte("layer"), 0o600)
	client, requests := fakeKiln(t, func(fakeRequest) (int, string) { return 200, vmDocument("[]") })
	if _, err := client.UseMergedLayer(t.Context(), "web", "data", 3, merged); err != nil {
		t.Fatal(err)
	}
	// The first request reads the spec of the disk.
	sent := requests()[1]
	if sent.line != "PUT /v1/vms/web/disks/data/merged-layer" {
		t.Error(sent.line)
	}
	expectJSON(t, strings.ReplaceAll(sent.body, merged, "M"), `{"count":3,"path":"M","layer":{"fd":0}}`)
	if _, err := sent.files[0].Write([]byte("x")); err == nil {
		t.Error("the layer is writable")
	}
	_, err := client.UseMergedLayer(t.Context(), "web", "data", 3, merged+"-none")
	if !errors.Is(err, fs.ErrNotExist) {
		t.Error(err)
	}
}

func TestLayersWithoutAPathAreMergedIntoANewFile(t *testing.T) {
	directory := scratch(t)
	merged := filepath.Join(directory, "merged")
	answers := []string{`{"listed":1,"unlisted":2}`, `{"listed":1,"unlisted":0}`}
	client, requests := fakeKiln(t, func(request fakeRequest) (int, string) {
		if len(answers) == 0 {
			return 404, `{"code":"KILN-E0310","detail":"No.","status":404}`
		}
		request.files[0].Write([]byte("layer"))
		answer := answers[0]
		answers = answers[1:]
		return 201, answer
	})
	counts, err := client.MergeUnlistedLayers(t.Context(), "web", "data", merged)
	if err != nil || *counts != (LayerCounts{Listed: 1, Unlisted: 2}) {
		t.Fatal(counts, err)
	}
	sent := requests()[0]
	if sent.line != "POST /v1/vms/web/disks/data/unlisted-layers" {
		t.Error(sent.line)
	}
	expectJSON(t, sent.body, `{"file":{"fd":0}}`)
	if content, _ := os.ReadFile(merged); string(content) != "layer" {
		t.Errorf("%q", content)
	}
	_, err = client.MergeUnlistedLayers(t.Context(), "web", "data", merged)
	if !errors.Is(err, fs.ErrExist) {
		t.Error(err)
	}
	// Neither an empty result nor an error leaves a file.
	other := filepath.Join(directory, "other")
	if counts, err := client.MergeUnlistedLayers(t.Context(), "web", "data", other); err != nil || counts.Unlisted != 0 {
		t.Error(counts, err)
	}
	if _, err := client.MergeUnlistedLayers(t.Context(), "web", "data", other); err == nil {
		t.Error("the error is missing")
	}
	if names := directoryNames(t, directory); names != "merged" {
		t.Error(names)
	}
}

func TestNothingIsLeftOfADiskThatWasRefused(t *testing.T) {
	directory := scratch(t)
	in := func(name string) string { return filepath.Join(directory, name) }
	os.WriteFile(in("image"), nil, 0o600)
	client, _ := fakeKiln(t, func(request fakeRequest) (int, string) {
		if strings.HasPrefix(request.line, "GET") {
			return 200, vmDocument("[]")
		}
		return 409, `{"code":"KILN-E0312","detail":"No.","status":409}`
	})
	disk := Disk{ID: "data", Path: in("image"), Overlay: in("overlay")}
	if _, err := client.AddDisk(t.Context(), "web", disk); !errors.Is(err, ErrNotHotpluggable) {
		t.Error(err)
	}
	if names := directoryNames(t, directory); names != "image" {
		t.Error(names)
	}
	for path, want := range map[string]error{in("none"): fs.ErrNotExist, directory: fs.ErrInvalid} {
		if _, err := client.AddDisk(t.Context(), "web", Disk{Path: path}); !errors.Is(err, want) {
			t.Error(err)
		}
	}
	divided := Disk{Path: in("image"), Format: DiskQcow2, ReferencedFiles: []string{in("base")}}
	if _, err := client.AddDisk(t.Context(), "web", divided); !errors.Is(err, errors.ErrUnsupported) {
		t.Error(err)
	}
}

func TestARefusedDiskKeepsTheNewOverlayOfAnotherCall(t *testing.T) {
	const refused = `{"code":"KILN-E0312","detail":"No.","status":409}`
	directory := scratch(t)
	in := func(name string) string { return filepath.Join(directory, name) }
	os.WriteFile(in("image"), nil, 0o600)
	disk := Disk{ID: "data", Path: in("image"), Overlay: in("overlay")}
	for answer, want := range map[int]string{201: "image overlay", 409: "image"} {
		arrived, release := make(chan struct{}), make(chan struct{})
		second, _ := fakeKiln(t, func(request fakeRequest) (int, string) {
			if strings.HasPrefix(request.line, "GET") {
				return 200, vmDocument("[]")
			}
			close(arrived)
			<-release
			if answer == 409 {
				return answer, refused
			}
			return answer, vmDocument("[]")
		})
		ended := make(chan error, 1)
		first, _ := fakeKiln(t, func(request fakeRequest) (int, string) {
			if strings.HasPrefix(request.line, "GET") {
				return 200, vmDocument("[]")
			}
			// The first call has created the overlay, and the second one opens it.
			go func() {
				_, err := second.AddDisk(t.Context(), "web", disk)
				ended <- err
			}()
			<-arrived
			return 409, refused
		})
		if _, err := first.AddDisk(t.Context(), "web", disk); !errors.Is(err, ErrNotHotpluggable) {
			t.Error(err)
		}
		if names := directoryNames(t, directory); names != "image overlay" {
			t.Error(names)
		}
		close(release)
		if err := <-ended; (err == nil) != (answer == 201) {
			t.Error(err)
		}
		if names := directoryNames(t, directory); names != want {
			t.Errorf("%d: %s", answer, names)
		}
		os.Remove(in("overlay"))
	}
}

func TestAnOpenNetworkIsAdded(t *testing.T) {
	device, err := os.Create(filepath.Join(scratch(t), "tap"))
	if err != nil {
		t.Fatal(err)
	}
	defer device.Close()
	client, requests := fakeKiln(t, func(fakeRequest) (int, string) {
		return 201, vmDocument("[]")
	})
	card := Network{ID: "lan", Tap: "tap9", Queues: 2, Vhost: true}
	files := []*os.File{device, device}
	backend := ChildNetwork{Device: device, OtherQueues: files[:1], MTU: 9000, Vhost: files}
	if _, err := client.AddNetwork(t.Context(), "web", card, backend); err != nil {
		t.Fatal(err)
	}
	request := requests()[0]
	if request.line != "PUT /v1/vms/web/networks/lan" || len(request.files) != 4 {
		t.Error(request.line, len(request.files))
	}
	expectJSON(t, request.body, `{"network":{"id":"lan","tap":"tap9","queues":2,"vhost":true},
		"device":{"fd":0},"other_queues":[{"fd":1}],"vhost":[{"fd":2},{"fd":3}],"mtu":9000}`)
	_, err = client.AddNetwork(t.Context(), "web", Network{ID: "lan"}, ChildNetwork{})
	if !errors.Is(err, fs.ErrInvalid) {
		t.Error(err)
	}
}

func TestAPmemDeviceIsAdded(t *testing.T) {
	image := filepath.Join(scratch(t), "image")
	if err := os.WriteFile(image, []byte("image"), 0o600); err != nil {
		t.Fatal(err)
	}
	client, requests := fakeKiln(t, func(request fakeRequest) (int, string) {
		return 201, vmDocument("[]")
	})
	for _, isReadOnly := range []bool{false, true} {
		device := Pmem{Path: image, ReadOnly: isReadOnly}
		if _, err := client.AddPmem(t.Context(), "web", device); err != nil {
			t.Fatal(err)
		}
		request := requests()[len(requests())-1]
		if request.line != "PUT /v1/vms/web/pmem/pmem0" || len(request.files) != 1 {
			t.Error(request.line, len(request.files))
		}
		flags, _, err := syscall.Syscall(syscall.SYS_FCNTL, request.files[0].Fd(), syscall.F_GETFL, 0)
		if err != 0 || (flags&syscall.O_ACCMODE == syscall.O_RDONLY) != isReadOnly {
			t.Error(flags, err)
		}
	}
	missing := Pmem{ID: "tools", Path: image + ".none"}
	if _, err := client.AddPmem(t.Context(), "web", missing); !errors.Is(err, fs.ErrNotExist) {
		t.Error(err)
	}
	if err := client.RemovePmem(t.Context(), "web", "pmem0"); err != nil {
		t.Error(err)
	}
}

func TestASharedDirectoryIsAdded(t *testing.T) {
	directory := scratch(t)
	client, requests := fakeKiln(t, func(request fakeRequest) (int, string) {
		return 201, vmDocument("[]")
	})
	for _, isReadOnly := range []bool{false, true} {
		share := Share{Path: directory, ReadOnly: isReadOnly}
		if _, err := client.AddShare(t.Context(), "web", share); err != nil {
			t.Fatal(err)
		}
		request := requests()[len(requests())-1]
		if request.line != "PUT /v1/vms/web/shares/share0" || len(request.files) != 1 {
			t.Error(request.line, len(request.files))
		}
		flags, _, err := syscall.Syscall(syscall.SYS_FCNTL, request.files[0].Fd(), syscall.F_GETFL, 0)
		if err != 0 || (flags&syscall.O_APPEND == 0) != isReadOnly {
			t.Error(flags, err)
		}
	}
	missing := Share{Tag: "src", Path: filepath.Join(directory, "none")}
	if _, err := client.AddShare(t.Context(), "web", missing); !errors.Is(err, fs.ErrNotExist) {
		t.Error(err)
	}
	if err := client.RemoveShare(t.Context(), "web", "share0"); err != nil {
		t.Error(err)
	}
}

func TestARemovalWaitsForTheGuest(t *testing.T) {
	const removed = `data: {"id":1,"type":"disk-removed","disk":"data"}` + "\n\n"
	present := 2
	client, requests := fakeKiln(t, func(request fakeRequest) (int, string) {
		if strings.HasSuffix(request.line, "/events") {
			return 200, removed + removed
		}
		if present > 0 {
			present--
			return 202, vmDocument(`[{"id":"data","path":"/data"}]`)
		}
		return 200, vmDocument("[]")
	})
	if err := client.RemoveDisk(t.Context(), "web", "data"); err != nil {
		t.Fatal(err)
	}
	var lines []string
	for _, request := range requests() {
		lines = append(lines, request.line)
	}
	want := "DELETE /v1/vms/web/disks/data, GET /v1/vms/web/events, GET /v1/vms/web, GET /v1/vms/web"
	if got := strings.Join(lines, ", "); got != want {
		t.Errorf("got %s", got)
	}
}

func TestARemovalReportsLostWrites(t *testing.T) {
	client, _ := fakeKiln(t, func(fakeRequest) (int, string) {
		return 200, `{"name":"web","state":"running","process":{"id":1},"spec":{},"lost_writes":` +
			`{"data":{"code":"KILN-E0104","title":"t","status":507,"type":"u","detail":"no space"}}}`
	})
	err := client.RemoveDisk(t.Context(), "web", "data")
	if !errors.Is(err, ErrHostExhausted) || !strings.Contains(err.Error(), "no space") {
		t.Errorf("got the error %v", err)
	}
	// A tag and the ID of a disk can be the same.
	if err := client.RemoveShare(t.Context(), "web", "data"); err != nil {
		t.Error(err)
	}
	if err := client.RemoveDisk(t.Context(), "web", "other"); err != nil {
		t.Error(err)
	}
}

func TestARemovalToleratesLostEvents(t *testing.T) {
	isPresent := true
	client, _ := fakeKiln(t, func(request fakeRequest) (int, string) {
		switch {
		case strings.HasSuffix(request.line, "/events"):
			// The event of the removal was discarded before the client connected.
			return 200, `data: {"id":1,"type":"missed"}` + "\n\n"
		case isPresent:
			isPresent = false
			return 202, vmDocument(`[{"id":"data","path":"/data"}]`)
		default:
			return 200, vmDocument("[]")
		}
	})
	if err := client.RemoveDisk(t.Context(), "web", "data"); err != nil {
		t.Error(err)
	}
}
