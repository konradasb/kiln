package kiln

import (
	"errors"
	"fmt"
	"hash/crc32"
	"io"
	"os"
	"path/filepath"
)

// MemoryRange is a range of guest memory.
type MemoryRange struct {
	// Offset is the start of the range in bytes, relative to the start of the
	// file "memory" in a snapshot.
	Offset int64

	// Size is the size of the range in bytes.
	Size int64
}

// SnapshotMemory returns the ranges of guest memory that the snapshot in a
// directory contains, in ascending order. A full snapshot contains all memory.
// An incremental one contains only the changes since its parent.
//
// Programs that store snapshots elsewhere can use SnapshotMemory to transfer
// only the changes. The holes in the file "memory" are not sufficient for this,
// because a hole can also be memory that was overwritten with zeros.
func SnapshotMemory(directory string) ([]MemoryRange, error) {
	header, err := readSnapshotHeader(directory)
	if err != nil {
		return nil, err
	}
	if header.Parent == "" {
		return []MemoryRange{{Offset: 0, Size: header.MemorySize}}, nil
	}
	ranges, err := header.readChangedPages(filepath.Join(directory, changedPagesFile))
	if err != nil {
		return nil, fmt.Errorf("kiln: cannot read the changed pages of the snapshot: %w", err)
	}
	return ranges, nil
}

// readChangedPages reads the bitmap of changed pages.
func (h *snapshotHeader) readChangedPages(path string) ([]MemoryRange, error) {
	if h.PageSize <= 0 || h.MemorySize <= 0 || h.MemorySize%h.PageSize != 0 {
		return nil, errors.New("the memory size is missing")
	}
	pages := h.MemorySize / h.PageSize
	bits, err := readFileOfSize(path, (pages+7)/8)
	if err != nil {
		return nil, err
	}
	if checksum := fmt.Sprintf("%08x", crc32.ChecksumIEEE(bits)); checksum != h.ChangedPagesCRC32 {
		return nil, fmt.Errorf("%s is damaged", path)
	}
	var ranges []MemoryRange
	for page := range pages {
		if bits[page/8]>>(page%8)&1 == 0 {
			continue
		}
		offset := page * h.PageSize
		if last := len(ranges) - 1; last >= 0 && ranges[last].Offset+ranges[last].Size == offset {
			ranges[last].Size += h.PageSize
		} else {
			ranges = append(ranges, MemoryRange{Offset: offset, Size: h.PageSize})
		}
	}
	return ranges, nil
}

// readFileOfSize reads a file that must have this size. It fails before it
// reads any other file, which could be larger than the memory of this program.
func readFileOfSize(path string, size int64) ([]byte, error) {
	file, err := os.Open(path)
	if err != nil {
		return nil, err
	}
	defer file.Close()
	information, err := file.Stat()
	if err != nil {
		return nil, err
	}
	if information.Size() != size {
		return nil, fmt.Errorf("the size of %s does not match the memory size", path)
	}
	return io.ReadAll(io.LimitReader(file, size))
}
