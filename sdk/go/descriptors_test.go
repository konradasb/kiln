package kiln

import (
	"fmt"
	"os"
	"slices"
	"testing"
)

func TestOpenFilesGoInPlaceOfPaths(t *testing.T) {
	client, requests := fakeKiln(t, func(fakeRequest) (int, string) { return 201, vmDocument("[]") })
	var paths []string
	var files []*os.File
	for range 2 {
		file, err := os.CreateTemp(t.TempDir(), "")
		if err != nil {
			t.Fatal(err)
		}
		defer file.Close()
		files = append(files, file)
		paths = append(paths, fmt.Sprintf("/dev/fd/%d", file.Fd()))
	}
	// The files are sent in ascending order of their numbers, and each only once. The second file
	// can have the lower number.
	_, err := client.Create(t.Context(), Spec{
		Boot:   Boot{Kernel: paths[1]},
		Disks:  []Disk{{Path: paths[0], Layers: []string{paths[1], "/dev/fd/x"}}},
		Serial: Serial{Path: "/dev/fd/007"},
	})
	if err != nil {
		t.Fatal(err)
	}
	sent := requests()[0].files
	if len(sent) != 2 {
		t.Fatalf("got %d files", len(sent))
	}
	slices.SortFunc(files, func(a, b *os.File) int { return int(a.Fd()) - int(b.Fd()) })
	for i, file := range files {
		want, _ := file.Stat()
		if got, err := sent[i].Stat(); err != nil || !os.SameFile(got, want) {
			t.Errorf("file %d: got %v, %v", i, got, err)
		}
	}
}

func TestOverridesNameDescriptorsToo(t *testing.T) {
	overrides := Overrides{
		Disks: map[string]DiskOverrides{"a": {
			Overlay: "/dev/fd/12",
			Layers:  []string{"/dev/fd/14/a/b", "/dev/fd/5/base", "/dev/fd/015/base", "/dev/fdx/1"},
		}},
		Networks: map[string]NetworkOverrides{"b": {Tap: "/dev/fd/3"}},
		Vsock:    &VsockOverrides{Socket: "/dev/fd/4"},
	}
	snapshot := &savedVM{Path: "/dev/fd/5", Overrides: overrides}
	WithParents("/parent", "/dev/fd/8").applyToRestore(&createVM{Snapshot: snapshot})
	files := map[string]string{"/parent/state": "/dev/fd/9", "/parent/memory": "/dev/fd/6"}
	WithSnapshotFiles(files).applyToRestore(&createVM{Snapshot: snapshot})
	WithMemoryServer("/dev/fd/7", 0).applyToRestore(&createVM{Snapshot: snapshot})
	got := createVM{Snapshot: snapshot}.descriptors()
	if !slices.Equal(got, []int{3, 4, 5, 6, 7, 8, 9, 12, 14}) {
		t.Errorf("got %v", got)
	}
}
