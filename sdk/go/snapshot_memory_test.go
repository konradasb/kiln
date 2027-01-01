package kiln

import (
	"fmt"
	"hash/crc32"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

// writeIncremental creates the state and the page map of an incremental
// snapshot.
func writeIncremental(t *testing.T, pages int, bits []byte) string {
	t.Helper()
	directory := t.TempDir()
	state := fmt.Sprintf(
		`{"kiln_snapshot":1,"id":"b","parent":"a","memory_bytes":%d,"page_bytes":4096,"changed_pages_crc32":"%08x"}`,
		pages*4096, crc32.ChecksumIEEE(bits))
	for name, content := range map[string]string{stateFile: state + "\n{}\n", changedPagesFile: string(bits)} {
		if err := os.WriteFile(filepath.Join(directory, name), []byte(content), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	return directory
}

func TestTheMemoryOfAnIncrementalSnapshotIsWhatChanged(t *testing.T) {
	for _, test := range []struct {
		pages int
		bits  []byte
		want  []MemoryRange
	}{
		{10, []byte{0, 0}, nil},
		{10, []byte{0b1000_0110, 0b11}, []MemoryRange{{4096, 8192}, {7 * 4096, 3 * 4096}}},
		{8, []byte{0xff}, []MemoryRange{{0, 8 * 4096}}},
	} {
		got, err := SnapshotMemory(writeIncremental(t, test.pages, test.bits))
		if err != nil || !slices.Equal(got, test.want) {
			t.Errorf("%b: got %v, %v", test.bits, got, err)
		}
	}
}

func TestAMapOfChangedPagesThatIsWrongIsRefused(t *testing.T) {
	directory := writeIncremental(t, 10, []byte{1, 0})
	path := filepath.Join(directory, changedPagesFile)
	// No host has the memory for a file of the last size.
	for _, size := range []int64{1, 3, 1 << 42} {
		if err := os.Truncate(path, size); err != nil {
			t.Fatal(err)
		}
		if _, err := SnapshotMemory(directory); err == nil || !strings.Contains(err.Error(), "does not match") {
			t.Error(size, err)
		}
	}
	if err := os.WriteFile(path, []byte{2, 0}, 0o600); err != nil {
		t.Fatal(err)
	}
	if _, err := SnapshotMemory(directory); err == nil || !strings.Contains(err.Error(), "damaged") {
		t.Error(err)
	}
	if _, err := SnapshotMemory(t.TempDir()); err == nil {
		t.Error("a missing snapshot was read")
	}
}

// Every release must read these snapshots of earlier releases.
func TestTheMemoryOfSnapshotsOfReleases(t *testing.T) {
	const releases = "../../crates/kiln-vmm/tests/snapshots"
	directories, err := filepath.Glob(filepath.Join(releases, "*", "*", stateFile))
	if err != nil || len(directories) == 0 {
		t.Fatalf("no snapshots of earlier releases: %v", err)
	}
	for _, path := range directories {
		ranges, err := SnapshotMemory(filepath.Dir(path))
		if err != nil {
			t.Error(err)
		}
		t.Logf("%s: %d ranges", path, len(ranges))
	}
}
