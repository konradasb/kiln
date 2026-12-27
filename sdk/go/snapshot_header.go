package kiln

import (
	"bufio"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"time"
)

// maxDescriptionSize is the maximum length of the first line of a snapshot
// state.
const maxDescriptionSize = 1 << 20

// snapshotHeader is the first line of a snapshot state, which all versions of
// the format have in common.
type snapshotHeader struct {
	Format            int    `json:"kiln_snapshot"`
	ID                string `json:"id"`
	Parent            string `json:"parent"`
	MemorySize        int64  `json:"memory_bytes"`
	PageSize          int64  `json:"page_bytes"`
	ChangedPagesCRC32 string `json:"changed_pages_crc32"`

	Kiln         string    `json:"kiln"`
	Architecture string    `json:"architecture"`
	Created      time.Time `json:"created"`
	Disks        []struct {
		ID string `json:"id"`
	} `json:"disks"`
}

// readSnapshotHeader reads the header of the snapshot in a directory.
func readSnapshotHeader(directory string) (*snapshotHeader, error) {
	path := filepath.Join(directory, stateFile)
	file, err := os.Open(path)
	if err != nil {
		return nil, fmt.Errorf("kiln: cannot read the snapshot: %w", err)
	}
	defer file.Close()
	line, err := bufio.NewReader(io.LimitReader(file, maxDescriptionSize)).ReadBytes('\n')
	var header *snapshotHeader
	if err == nil {
		header, err = parseSnapshotHeader(line)
	}
	if err != nil {
		return nil, fmt.Errorf("kiln: %s is not the state of a snapshot: %w", path, err)
	}
	return header, nil
}

// parseSnapshotHeader parses the first line of the state.
func parseSnapshotHeader(line []byte) (*snapshotHeader, error) {
	header := new(snapshotHeader)
	if err := json.Unmarshal(line, header); err != nil {
		return nil, err
	}
	if header.Format == 0 || header.ID == "" {
		return nil, errors.New("the snapshot has no ID")
	}
	return header, nil
}
