package kiln

import (
	"errors"
	"os"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
)

func TestTheFilesOfADiskBypassThePageCache(t *testing.T) {
	directory := scratch(t)
	in := func(name string) string { return filepath.Join(directory, name) }
	os.WriteFile(in("image"), []byte("image"), 0o600)
	client, requests := fakeKiln(t, func(fakeRequest) (int, string) {
		return 200, vmDocument(`[{"id":"data","path":"/data","direct_io":true},{"id":"disk1","path":"/a"}]`)
	})
	for _, disk := range []Disk{
		{ID: "new", Path: in("image"), Overlay: in("overlay"), DirectIO: true},
		{ID: "new", Path: in("image"), TemporaryOverlay: directory, DirectIO: true},
	} {
		_, err := client.AddDisk(t.Context(), "web", disk)
		if errors.Is(err, syscall.EINVAL) {
			t.Skip("the file system does not support direct I/O")
		}
		if err != nil {
			t.Fatal(err)
		}
	}
	for disk, count := range map[string]int{"data": 1, "disk1": 0} {
		if _, err := client.UseMergedLayer(t.Context(), "web", disk, 1, in("image")); err != nil {
			t.Fatal(err)
		}
		sent := requests()
		if got := directCount(t, sent[len(sent)-1].files); got != count {
			t.Errorf("%s: got %d files with O_DIRECT, want %d", disk, got, count)
		}
	}
	for _, request := range requests() {
		if strings.HasSuffix(request.line, "/disks/new") && directCount(t, request.files) != 3 {
			t.Errorf("%s: a file uses the page cache", request.line)
		}
	}
}

// directCount returns the number of files that are open with O_DIRECT.
func directCount(t *testing.T, files []*os.File) int {
	t.Helper()
	count := 0
	for _, file := range files {
		flags, _, errno := syscall.Syscall(syscall.SYS_FCNTL, file.Fd(), syscall.F_GETFL, 0)
		if errno != 0 {
			t.Fatal(errno)
		}
		if flags&syscall.O_DIRECT != 0 {
			count++
		}
	}
	return count
}
