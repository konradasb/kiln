package kiln

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"sync/atomic"
	"testing"
	"time"
)

const snapshotDocument = `{"id":"s2","kiln":"1.0.0","architecture":"x86_64",` +
	`"created":"2026-12-23T01:02:03Z","memory_size":"128MiB"}`

func directoryNames(t *testing.T, path string) string {
	t.Helper()
	entries, err := os.ReadDir(path)
	if err != nil {
		t.Fatal(err)
	}
	var names []string
	for _, entry := range entries {
		names = append(names, entry.Name())
	}
	return strings.Join(names, " ")
}

func TestASnapshotGoesToFilesThatTheClientMakes(t *testing.T) {
	disks := `[{"id":"a","path":"/a","overlay":"/a.o"},{"id":"b","path":"/b"},` +
		`{"id":"c","path":"/c","temporary_overlay":"/tmp"}]`
	client, requests := fakeKiln(t, func(request fakeRequest) (int, string) {
		if strings.HasPrefix(request.line, "GET") {
			return 200, vmDocument(disks)
		}
		for _, file := range request.files {
			io.WriteString(file, "content")
		}
		return 201, snapshotDocument
	})
	directory := filepath.Join(scratch(t), "snapshot")
	snapshot, err := client.Snapshot(t.Context(), "web", directory, ChangesSince("s1"), WithDisks())
	if err != nil {
		t.Fatal(err)
	}
	if snapshot.ID != "s2" || snapshot.MemorySize != 128*MiB {
		t.Errorf("got %+v", snapshot)
	}
	if names := directoryNames(t, directory); names != "changed-pages disk-a disk-c memory state" {
		t.Error(names)
	}
	expectJSON(t, requests()[1].body, `{"state":{"fd":0},"memory":{"fd":1},
		"incremental":{"parent":"s1","changed_pages":{"fd":2}},
		"disks":{"a":{"fd":3},"c":{"fd":4}}}`)
	content, err := os.ReadFile(filepath.Join(directory, "disk-c"))
	if err != nil || string(content) != "content" {
		t.Errorf("got %q, %v", content, err)
	}
	if info, _ := os.Stat(directory); info.Mode().Perm() != 0o700 {
		t.Error(info.Mode())
	}
}

func TestASnapshotStreamGoesToAPipe(t *testing.T) {
	disks := `[{"id":"a","path":"/a","overlay":"/a.o"},{"id":"c","path":"/c","temporary_overlay":"/tmp"}]`
	client, requests := fakeKiln(t, func(request fakeRequest) (int, string) {
		if strings.HasPrefix(request.line, "GET") {
			return 200, vmDocument(disks)
		}
		io.WriteString(request.files[0], "content")
		request.files[0].Close()
		return 201, snapshotDocument
	})
	reader, writer, err := os.Pipe()
	if err != nil {
		t.Fatal(err)
	}
	defer reader.Close()
	_, err = client.StreamSnapshot(t.Context(), "web", writer, ChangesSince("s1"))
	writer.Close()
	if err != nil {
		t.Fatal(err)
	}
	expectJSON(t, requests()[1].body, `{"stream":{"fd":0,"parent":"s1","disks":["c"]}}`)
	if content, err := io.ReadAll(reader); err != nil || string(content) != "content" {
		t.Errorf("got %q, %v", content, err)
	}
}

func TestADiskIDThatIsNoFileNameIsRefused(t *testing.T) {
	for _, id := range []string{"", "/../../other", "a/b", "a\\u0000b", strings.Repeat("a", 201)} {
		disks := `[{"id":"` + id + `","path":"/a","temporary_overlay":"/tmp"}]`
		client, requests := fakeKiln(t, func(fakeRequest) (int, string) { return 200, vmDocument(disks) })
		// The directory cannot be created, so an attempt would fail with another error.
		_, err := client.Snapshot(t.Context(), "web", "/nothing/snapshot")
		if !errors.Is(err, ErrInvalidResponse) {
			t.Errorf("%.20q: got %v", id, err)
		}
		if sent := len(requests()); sent != 1 {
			t.Errorf("%.20q: %d requests", id, sent)
		}
	}
}

func TestNothingIsLeftOfASnapshotThatFailed(t *testing.T) {
	for want, disks := range map[error]string{
		ErrVMNotFound:      `[]`,
		ErrInvalidResponse: `[{"id":"a/../../../b","path":"/a","temporary_overlay":"/tmp"}]`,
	} {
		client, _ := fakeKiln(t, func(request fakeRequest) (int, string) {
			if strings.HasPrefix(request.line, "GET") {
				return 200, vmDocument(disks)
			}
			return 404, notFound
		})
		parent := scratch(t)
		_, err := client.Snapshot(t.Context(), "web", filepath.Join(parent, "snapshot"))
		if !errors.Is(err, want) {
			t.Errorf("got %v, want %v", err, want)
		}
		if names := directoryNames(t, parent); names != "" {
			t.Error(names)
		}
	}
}

func TestNothingIsLeftOfACancelledSnapshot(t *testing.T) {
	reason := errors.New("enough")
	ctx, cancel := context.WithCancelCause(t.Context())
	client, _ := fakeKiln(t, func(request fakeRequest) (int, string) {
		if strings.HasPrefix(request.line, "GET") {
			return 200, vmDocument(`[]`)
		}
		cancel(reason)
		time.Sleep(20 * time.Millisecond)
		return 0, ""
	})
	parent := scratch(t)
	_, err := client.Snapshot(ctx, "web", filepath.Join(parent, "snapshot"))
	if !errors.Is(err, reason) {
		t.Error(err)
	}
	if names := directoryNames(t, parent); names != "" {
		t.Error(names)
	}
}

func TestAWorkingSetIsAddedToItsSnapshot(t *testing.T) {
	var isRefused atomic.Bool
	client, requests := fakeKiln(t, func(request fakeRequest) (int, string) {
		if isRefused.Load() {
			return 404, notFound
		}
		io.WriteString(request.files[0], "pages")
		return 200, `{"snapshot":"s1","read_size":"4KiB","written_size":"8KiB"}`
	})
	directory := scratch(t)
	state := filepath.Join(directory, "state")
	os.WriteFile(state, []byte(`{"kiln_snapshot":1,"id":"s1"}`+"\n{}\n"), 0o600)
	other := filepath.Join(t.TempDir(), "other")
	os.WriteFile(other, []byte("unrelated"), 0o600)
	os.Symlink(other, filepath.Join(directory, "working-set.unfinished"))
	set, err := client.RecordWorkingSet(t.Context(), "web", directory)
	if err != nil || set.WrittenSize != 8*KiB {
		t.Errorf("got %+v, %v", set, err)
	}
	expectJSON(t, requests()[0].body, `{"snapshot":"s1","file":{"fd":0}}`)
	if content, _ := os.ReadFile(other); string(content) != "unrelated" {
		t.Errorf("another file has the content %q", content)
	}
	isRefused.Store(true)
	if _, err := client.RecordWorkingSet(t.Context(), "web", directory); err == nil {
		t.Error("the working set was recorded")
	}
	if names := directoryNames(t, directory); names != "state working-set" {
		t.Error(names)
	}
	os.WriteFile(state, []byte("{}\n"), 0o600)
	_, err = client.RecordWorkingSet(t.Context(), "web", directory)
	if err == nil || !strings.Contains(err.Error(), "is not the state of a snapshot") {
		t.Error(err)
	}
}

func TestAWorkingSetIsNeverThatOfAConcurrentRecording(t *testing.T) {
	directory := scratch(t)
	header := []byte(`{"kiln_snapshot":1,"id":"s1"}` + "\n{}\n")
	os.WriteFile(filepath.Join(directory, "state"), header, 0o600)
	unfinished := filepath.Join(directory, "working-set.unfinished")
	for _, status := range []int{200, 404} {
		client, _ := fakeKiln(t, func(fakeRequest) (int, string) {
			// Another program begins, and has not written everything yet.
			os.Remove(unfinished)
			os.WriteFile(unfinished, []byte("incomplete"), 0o600)
			if status == 404 {
				return status, notFound
			}
			return status, `{"snapshot":"s1","read_size":"4KiB","written_size":"8KiB"}`
		})
		if _, err := client.RecordWorkingSet(t.Context(), "web", directory); err == nil {
			t.Error("the working set was recorded")
		}
		if names := directoryNames(t, directory); names != "state working-set.unfinished" {
			t.Error(names)
		}
	}
}

func TestNothingIsLeftOfAWorkingSetWithoutAPlace(t *testing.T) {
	client, _ := fakeKiln(t, func(fakeRequest) (int, string) {
		return 200, `{"snapshot":"s1","read_size":"4KiB","written_size":"8KiB"}`
	})
	directory := scratch(t)
	header := []byte(`{"kiln_snapshot":1,"id":"s1"}` + "\n{}\n")
	os.WriteFile(filepath.Join(directory, "state"), header, 0o600)
	// A file cannot replace a directory.
	os.Mkdir(filepath.Join(directory, "working-set"), 0o700)
	if _, err := client.RecordWorkingSet(t.Context(), "web", directory); err == nil {
		t.Error("the working set was recorded")
	}
	if names := directoryNames(t, directory); names != "state working-set" {
		t.Error(names)
	}
}

func TestRestoreSendsWhatIsDifferent(t *testing.T) {
	client, requests := fakeKiln(t, func(fakeRequest) (int, string) { return 201, vmDocument("[]") })
	no := false
	for _, options := range [][]RestoreOption{nil, {
		Paused(), WithParents("/p1", "/p2"), WithMemoryServer("/m", 3*time.Second),
		WithDiskServer(LayerServer{Socket: "/d", OnTimeout: DiskTimeoutStop}),
		WithClockContinued(), WithMemoryLoaded(), WithOverrides(Overrides{
			Name:   "web-2",
			Memory: MemoryOverrides{TrackChanges: &no},
			Disks:  map[string]DiskOverrides{"disk0": {Overlay: "/o"}},
		}),
	}} {
		if _, err := client.Restore(t.Context(), "/s", options...); err != nil {
			t.Fatal(err)
		}
	}
	expectJSON(t, requests()[0].body, `{"snapshot":{"path":"/s"},"start":true}`)
	expectJSON(t, requests()[1].body, `{"snapshot":{"path":"/s","parents":["/p1","/p2"],
		"memory":{"source":"server","load":"eager","socket":"/m","timeout_ms":3000},
		"disk_server":{"socket":"/d","on_timeout":"stop"},
		"clock":"continue","overrides":{"name":"web-2","memory":{"track_changes":false},
		"disks":{"disk0":{"overlay":"/o"}}}}}`)
}

// An empty list or map removes the saved values, and nil keeps them.
func TestAnEmptyOverrideIsSent(t *testing.T) {
	document := func(overrides Overrides) string {
		encoded, err := json.Marshal(overrides)
		if err != nil {
			t.Fatal(err)
		}
		return string(encoded)
	}
	expectJSON(t, document(Overrides{
		Disks: map[string]DiskOverrides{"disk0": {Layers: []string{}, ReferencedFiles: []string{}}},
		Vsock: &VsockOverrides{HostPorts: map[uint32]string{}},
	}), `{"disks":{"disk0":{"layers":[],"referenced_files":[]}},"vsock":{"host_ports":{}}}`)
	expectJSON(t, document(Overrides{
		Disks: map[string]DiskOverrides{"disk0": {}},
		Vsock: &VsockOverrides{},
	}), `{"disks":{"disk0":{}},"vsock":{}}`)
}

// endingReader returns no data, and ends the context at the same time.
type endingReader struct{ cancel context.CancelFunc }

func (r endingReader) Read([]byte) (int, error) {
	r.cancel()
	return 0, io.EOF
}

func TestACancelledSnapshotLeavesThePipeUsable(t *testing.T) {
	reader, writer, err := os.Pipe()
	if err != nil {
		t.Fatal(err)
	}
	defer reader.Close()
	defer writer.Close()
	for range 1000 {
		ctx, cancel := context.WithCancel(t.Context())
		if _, err := copySnapshot(ctx, endingReader{cancel}, writer); err == nil {
			t.Fatal("an empty stream is complete")
		}
		// The deadline of the cancelled copy must not arrive later.
		runtime.Gosched()
		if _, err := writer.Write([]byte("x")); err != nil {
			t.Fatal(err)
		}
	}
}
