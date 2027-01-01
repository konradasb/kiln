package kiln

import (
	"errors"
	"math"
	"net/http"
	"strings"
	"sync/atomic"
	"testing"
)

func TestMemoryChangesWhileTheVMRuns(t *testing.T) {
	client, requests := fakeKiln(t, func(request fakeRequest) (int, string) {
		if strings.HasPrefix(request.line, http.MethodPatch) {
			return http.StatusOK, vmDocument("[]")
		}
		return http.StatusOK, `{"size":"0B","actual_size":"1GiB","guest":{"free":"2MiB"},"new":1}`
	})
	// An explicit zero differs from an omitted value.
	empty := ByteSize(0)
	size := 2 * GiB
	vm, err := client.Update(t.Context(), "web", Update{
		Memory:  &MemoryUpdate{Size: &size},
		Balloon: &BalloonOverrides{Size: &empty},
	})
	if err != nil || vm.Name != "web" {
		t.Fatal(vm, err)
	}
	balloon, err := client.Balloon(t.Context(), "web")
	if err != nil {
		t.Fatal(err)
	}
	if balloon.ActualSize != GiB || *balloon.Guest.Free != 2*MiB || balloon.Guest.Total != nil {
		t.Errorf("got %+v", balloon)
	}
	first, second := requests()[0], requests()[1]
	if first.line != "PATCH /v1/vms/web" || second.line != "GET /v1/vms/web/balloon" {
		t.Error(first.line, second.line)
	}
	expectJSON(t, first.body, `{"memory":{"size":"2GiB"},"balloon":{"size":"0B"}}`)
}

func TestFreeMemoryIsReclaimed(t *testing.T) {
	client, requests := fakeKiln(t, func(fakeRequest) (int, string) {
		return http.StatusOK, `{"size":"412MiB","new":1}`
	})
	if size, err := client.ReclaimMemory(t.Context(), "web"); err != nil || size != 412*MiB {
		t.Error(size, err)
	}
	if line := requests()[0].line; line != "POST /v1/vms/web/balloon/reclaim" {
		t.Error(line)
	}
}

func TestADiskGetsAnotherSize(t *testing.T) {
	client, requests := fakeKiln(t, func(fakeRequest) (int, string) {
		return http.StatusOK, vmDocument("[]")
	})
	if err := client.ResizeDisk(t.Context(), "web", "disk0", 20*GiB); err != nil {
		t.Fatal(err)
	}
	expectJSON(t, requests()[0].body, `{"disks":{"disk0":{"size":"20GiB"}}}`)
}

func TestTheStepGrowsWithTheMemory(t *testing.T) {
	if step := (Memory{Max: math.MaxUint64}).Step(); step != 1<<55 {
		t.Errorf("got a step of %d for the maximum size", step)
	}
	// The unit tests of Kiln contain the same values.
	for maximum, step := range map[ByteSize]ByteSize{
		0: 2, 1: 2, 2: 4, 3: 8, 4: 8, 64: 128, 1025: 4096,
	} {
		if got := (Memory{Max: maximum * GiB}).Step(); got != step*MiB {
			t.Errorf("got a step of %s for %d GiB", got, maximum)
		}
	}
}

func TestResizingWaitsUntilTheGuestIsDone(t *testing.T) {
	var asked atomic.Int32
	client, requests := fakeKiln(t, func(request fakeRequest) (int, string) {
		if request.header.Get("Last-Event-ID") != "" {
			return http.StatusNotFound, vmNotFound
		}
		if strings.HasSuffix(request.line, "/events") {
			// The first event belongs to an earlier request.
			resized := `data: {"id":4,"time":"2026-12-23T01:02:03Z",` +
				`"type":"memory-resized","size":"1GiB"}` + "\n\n"
			return http.StatusOK, resized + resized
		}
		size := "512MiB"
		if asked.Add(1) == 3 {
			size = "1GiB"
		}
		return http.StatusOK, `{"name":"web","state":"running",` +
			`"memory":{"state":"resident","size":"` + size + `"}}`
	})
	if err := client.ResizeMemory(t.Context(), "web", GiB); err != nil {
		t.Fatal(err)
	}
	if count := asked.Load(); count != 3 {
		t.Errorf("the client sent %d requests", count)
	}
	expectJSON(t, requests()[0].body, `{"memory":{"size":"1GiB"}}`)
	// The guest has the requested memory already.
	asked.Store(2)
	if err := client.ResizeMemory(t.Context(), "web", GiB); err != nil || asked.Load() != 3 {
		t.Error(err, asked.Load())
	}
	// The VM is deleted before the guest has the requested memory.
	if err := client.ResizeMemory(t.Context(), "web", GiB); !errors.Is(err, ErrInterrupted) {
		t.Error(err)
	}
}

func TestResizingToleratesLostEvents(t *testing.T) {
	var asked atomic.Int32
	client, _ := fakeKiln(t, func(request fakeRequest) (int, string) {
		if strings.HasSuffix(request.line, "/events") {
			// The event of the resize was discarded before the client connected.
			return http.StatusOK, `data: {"id":4,"time":"2026-12-23T01:02:03Z","type":"missed"}` + "\n\n"
		}
		size := "512MiB"
		if asked.Add(1) == 2 {
			size = "1GiB"
		}
		return http.StatusOK, `{"name":"web","state":"running",` +
			`"memory":{"state":"resident","size":"` + size + `"}}`
	})
	if err := client.ResizeMemory(t.Context(), "web", GiB); err != nil {
		t.Error(err)
	}
}

func TestResizingWaitsUntilTheGuestHasReleasedItsVCPUs(t *testing.T) {
	var asked atomic.Int32
	client, requests := fakeKiln(t, func(request fakeRequest) (int, string) {
		if strings.HasSuffix(request.line, "/events") {
			return http.StatusOK, `data: {"id":4,"time":"2026-12-25T01:02:03Z",` +
				`"type":"vcpus-resized","count":2}` + "\n\n"
		}
		count := "4"
		if asked.Add(1) == 2 {
			count = "2"
		}
		return http.StatusOK, `{"name":"web","state":"running","cpu":{"count":` + count + `}}`
	})
	if err := client.ResizeVCPUs(t.Context(), "web", 2); err != nil || asked.Load() != 2 {
		t.Error(err, asked.Load())
	}
	expectJSON(t, requests()[0].body, `{"cpu":{"count":2}}`)
}

func TestAGuestCanBeLeftWithNothingToReach(t *testing.T) {
	client, requests := fakeKiln(t, func(fakeRequest) (int, string) {
		return 200, `{"name":"web","state":"running","spec":{"name":"web"}}`
	})
	for _, reach := range [][]string{nil, {"internet", "10.0.0.5:5432"}} {
		if err := client.AllowOnly(t.Context(), "web", "net0", reach...); err != nil {
			t.Fatal(err)
		}
	}
	expectJSON(t, requests()[0].body, `{"networks":{"net0":{"reach":[]}}}`)
	expectJSON(t, requests()[1].body, `{"networks":{"net0":{"reach":["internet","10.0.0.5:5432"]}}}`)
}
