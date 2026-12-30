package kiln

import (
	"bufio"
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"hash"
	"hash/crc32"
	"io"
	"slices"
	"strings"
)

const (
	// streamFormat is the version of the stream format that this package reads.
	streamFormat = 1

	// maxRecordSize is the maximum length of a line in a stream, and of the first
	// line of the file "state".
	maxRecordSize = 4 << 10

	// maxStateSize is the maximum length of the file "state", which Kiln has too.
	maxStateSize = 256<<20 + 4097

	// pieceSize is the number of bytes that are read at once.
	pieceSize = 1 << 20
)

// snapshotSink accepts the files of a stream. Content that is not written is
// zeros.
type snapshotSink interface {
	// beginFile starts a file of this length.
	beginFile(name string, size int64) error

	// writeData stores content of the file that was started last. The content is
	// within the length of the file.
	writeData(position int64, data []byte) error
}

// snapshotStream is a snapshot stream of which the file "state" has been read.
// docs/snapshot-format.md in Kiln's repository describes the format.
type snapshotStream struct {
	input    *bufio.Reader
	checksum hash.Hash32
	header   *snapshotHeader
	state    []byte
}

// streamRecord is a line of a stream after the first. One of the fields is set.
type streamRecord struct {
	File *struct {
		Name  string `json:"name"`
		Bytes int64  `json:"bytes"`
	} `json:"file"`
	Data *struct {
		Position int64 `json:"position"`
		Bytes    int64 `json:"bytes"`
	} `json:"data"`
	End *struct {
		CRC32 string `json:"crc32"`
	} `json:"end"`
}

// openSnapshotStream reads a stream up to and including the file "state".
func openSnapshotStream(input io.Reader) (*snapshotStream, error) {
	s := &snapshotStream{
		input:    bufio.NewReaderSize(input, 64<<10),
		checksum: crc32.NewIEEE(),
	}
	line, err := s.readLine()
	if err != nil {
		return nil, err
	}
	var preamble struct {
		Format int `json:"kiln_snapshot_stream"`
	}
	if err := json.Unmarshal(line, &preamble); err != nil || preamble.Format < 1 {
		return nil, damaged("it is not a snapshot")
	}
	if preamble.Format > streamFormat {
		return nil, damaged(fmt.Sprintf("its format %d is too new", preamble.Format))
	}
	s.checksum.Write(line)
	if err := s.readState(); err != nil {
		return nil, err
	}
	// Kiln has this limit too. It also limits the number of disks, each of which has
	// an open file.
	first, _, isComplete := bytes.Cut(s.state[:min(len(s.state), maxRecordSize)], []byte("\n"))
	if !isComplete {
		return nil, damaged("the first line of its state is too long")
	}
	if s.header, err = parseSnapshotHeader(first); err != nil {
		return nil, damaged(err.Error())
	}
	return s, nil
}

// readState reads the first file, which must be "state".
func (s *snapshotStream) readState() error {
	record, err := s.readRecord()
	if err != nil {
		return err
	}
	file := record.File
	if file == nil || file.Name != stateFile || file.Bytes < 0 || file.Bytes > maxStateSize {
		return damaged("it does not start with the state")
	}
	for int64(len(s.state)) < file.Bytes {
		record, err := s.readRecord()
		if err != nil {
			return err
		}
		data, start := record.Data, int64(len(s.state))
		if data == nil || data.Position != start || data.Bytes < 1 || data.Bytes > file.Bytes-start {
			return damaged("its state has a gap")
		}
		err = s.readData(data.Bytes, func(piece []byte) error {
			s.state = append(s.state, piece...)
			return nil
		})
		if err != nil {
			return err
		}
	}
	return nil
}

// readFiles passes all other files to a sink. The stream is known to be complete
// and undamaged only if this returns no error.
func (s *snapshotStream) readFiles(sink snapshotSink) error {
	expected, err := s.header.filesInStream()
	if err != nil {
		return err
	}
	// The length of the current file, and the end of the content that it has so far.
	var size, end int64
	for {
		record, err := s.readRecord()
		switch {
		case err != nil:
			return err
		case record.File != nil:
			file := record.File
			if len(expected) == 0 || file.Name != expected[0] || file.Bytes < 0 {
				return damaged("it has an unexpected file")
			}
			if file.Name == memoryFile && file.Bytes != s.header.MemorySize {
				return damaged("its memory has the wrong length")
			}
			expected = expected[1:]
			size, end = file.Bytes, 0
			if err := sink.beginFile(file.Name, size); err != nil {
				return err
			}
		case record.Data != nil:
			data := record.Data
			if data.Position < end || data.Bytes < 0 || data.Bytes > size-data.Position {
				return damaged("a block of data is out of place")
			}
			end = data.Position
			err := s.readData(data.Bytes, func(piece []byte) error {
				position := end
				end += int64(len(piece))
				return sink.writeData(position, piece)
			})
			if err != nil {
				return err
			}
		case len(expected) > 0:
			return damaged("it lacks a file")
		default:
			return nil
		}
	}
}

// readRecord reads the next record. The checksum in the last one is verified.
func (s *snapshotStream) readRecord() (*streamRecord, error) {
	line, err := s.readLine()
	if err != nil {
		return nil, err
	}
	record := new(streamRecord)
	if err := json.Unmarshal(line, record); err != nil {
		return nil, damaged("a record is invalid")
	}
	switch {
	case record.File != nil, record.Data != nil:
		s.checksum.Write(line)
	case record.End == nil:
		return nil, damaged("a record is invalid")
	case record.End.CRC32 != fmt.Sprintf("%08x", s.checksum.Sum32()):
		return nil, damaged("the checksum does not match")
	}
	return record, nil
}

// readLine reads a line with its line ending. The line is valid until the next
// read.
func (s *snapshotStream) readLine() ([]byte, error) {
	line, err := s.input.ReadSlice('\n')
	if errors.Is(err, bufio.ErrBufferFull) || len(line) > maxRecordSize {
		return nil, damaged("a line is too long")
	}
	if err != nil {
		return nil, cutOff(err)
	}
	return line, nil
}

// readData passes the next bytes to a function, piece by piece.
func (s *snapshotStream) readData(size int64, use func([]byte) error) error {
	// Memory is allocated only for one piece, not for a length that the stream claims.
	piece := make([]byte, min(size, pieceSize))
	for size > 0 {
		piece = piece[:min(size, pieceSize)]
		if _, err := io.ReadFull(s.input, piece); err != nil {
			return cutOff(err)
		}
		s.checksum.Write(piece)
		if err := use(piece); err != nil {
			return err
		}
		size -= int64(len(piece))
	}
	return nil
}

// filesInStream returns the names of the files that follow "state" in a stream.
func (h *snapshotHeader) filesInStream() ([]string, error) {
	var names []string
	if h.Parent != "" {
		names = append(names, changedPagesFile)
	}
	names = append(names, memoryFile)
	for _, disk := range h.Disks {
		if disk.ID == "" || strings.ContainsAny(disk.ID, "/\x00") {
			return nil, damaged(fmt.Sprintf("a disk has the ID %q", disk.ID))
		}
		name := diskFilePrefix + disk.ID
		if slices.Contains(names, name) {
			return nil, damaged(fmt.Sprintf("it has the disk %q twice", disk.ID))
		}
		names = append(names, name)
	}
	return names, nil
}

// damaged returns the error for a stream with invalid content.
func damaged(problem string) error {
	return fmt.Errorf("%w: the snapshot stream is damaged: %s", ErrInvalidResponse, problem)
}

// cutOff returns the error for a stream that ends too early.
func cutOff(err error) error {
	if errors.Is(err, io.EOF) {
		err = io.ErrUnexpectedEOF
	}
	return fmt.Errorf("%w: the snapshot stream is incomplete: %w", ErrInterrupted, err)
}
