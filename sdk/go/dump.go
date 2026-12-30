package kiln

import (
	"bytes"
	"context"
	"debug/elf"
	"encoding/binary"
	"errors"
	"fmt"
	"io"
	"net/http"
	"os"
)

// Dump describes a crash dump.
type Dump struct {
	// Kernel is the release of the Linux kernel in the guest, such as "6.18.53".
	// Debuggers need exactly this kernel with its debug information. It is empty
	// if the memory of the guest does not contain the description of a kernel,
	// for example before the guest has booted.
	Kernel string `json:"kernel,omitempty"`
}

// createDump is the request for a crash dump, in either a file or a stream.
type createDump struct {
	File   *passedFile   `json:"file,omitempty"`
	Stream *streamedDump `json:"stream,omitempty"`
}

// streamedDump is the output of a crash dump. Without a position, it is the
// response.
type streamedDump struct {
	Position *int `json:"fd,omitempty"`
}

// CreateDump writes a crash dump of a VM to a new file: an ELF core file with the
// memory of the guest and the registers of its vCPUs. Debuggers such as crash and
// drgn can read it. The guest continues to run while its memory is copied, except
// for a short pause.
//
// The file is always on the host of this program. A VM on another host is paused
// until all data has arrived. If CreateDump fails or the context ends, no file
// remains. The dump contains all secrets in the memory of the guest, so only this
// user can read it.
func (c *Client) CreateDump(ctx context.Context, name, path string) (dump *Dump, err error) {
	file, err := os.OpenFile(path, os.O_RDWR|os.O_CREATE|os.O_EXCL, 0o600)
	if err != nil {
		return nil, fmt.Errorf("kiln: cannot make a crash dump: %w", err)
	}
	defer func() {
		err = errors.Join(err, file.Close())
		if err != nil {
			dump = nil
			err = errors.Join(err, os.Remove(path))
		}
	}()
	if c.remote != nil {
		return c.receiveDump(ctx, name, file)
	}
	var passed passedFiles
	position := passed.add(file)
	return do[Dump](ctx, c, request{
		method: http.MethodPost, path: vmPath(name, "dumps"),
		body: createDump{File: &position}, files: passed,
	})
}

// receiveDump requests a dump as the response, and stores it.
func (c *Client) receiveDump(ctx context.Context, name string, file *os.File) (*Dump, error) {
	response, err := c.send(ctx, request{
		method: http.MethodPost, path: vmPath(name, "dumps"),
		body: createDump{Stream: &streamedDump{}},
	})
	if err != nil {
		return nil, err
	}
	defer response.Body.Close()
	size, err := io.Copy(file, responseBody{response.Body})
	if err != nil {
		if ctx.Err() != nil {
			return nil, context.Cause(ctx)
		}
		return nil, fmt.Errorf("kiln: cannot receive the crash dump: %w", err)
	}
	dump, err := readDump(file, size)
	if err != nil {
		return nil, fmt.Errorf("%w: incomplete crash dump: %w", ErrInvalidResponse, err)
	}
	if err := file.Sync(); err != nil {
		return nil, fmt.Errorf("kiln: cannot make a crash dump: %w", err)
	}
	return dump, nil
}

// responseBody is the body of a response. A failed read matches [ErrInterrupted],
// unlike a failed write to the destination of a copy.
type responseBody struct {
	io.Reader
}

// Read reads the next bytes.
func (b responseBody) Read(data []byte) (int, error) {
	size, err := b.Reader.Read(data)
	if err != nil && !errors.Is(err, io.EOF) {
		err = fmt.Errorf("%w: %w", ErrInterrupted, err)
	}
	return size, err
}

// maxNotesSize is the maximum size of all notes that are read from a dump.
const maxNotesSize = 16 << 20

// readDump verifies that a stored dump has this size. An interrupted connection
// looks like the end of the dump, but the start of the dump contains its size.
//
// The package debug/elf is not meant for hostile files. It would for example
// decompress sections of any size, so this reads only the program headers, which
// follow the header in the dumps of Kiln.
func readDump(file io.ReaderAt, size int64) (*Dump, error) {
	content := io.NewSectionReader(file, 0, size)
	var header elf.Header64
	if err := binary.Read(content, binary.LittleEndian, &header); err != nil {
		return nil, err
	}
	if !bytes.HasPrefix(header.Ident[:], []byte(elf.ELFMAG)) {
		return nil, errors.New("the file is not in the ELF format")
	}
	segments := make([]elf.Prog64, header.Phnum)
	if err := binary.Read(content, binary.LittleEndian, segments); err != nil {
		return nil, err
	}
	// A hostile sender could otherwise have the same notes read thousands of times.
	unread := uint64(maxNotesSize)
	var end uint64
	dump := &Dump{}
	for _, segment := range segments {
		if segment.Off > uint64(size) || segment.Filesz > uint64(size)-segment.Off {
			return nil, fmt.Errorf("a segment is not within the %d bytes", size)
		}
		end = max(end, segment.Off+segment.Filesz)
		if elf.ProgType(segment.Type) == elf.PT_NOTE && segment.Filesz <= unread {
			unread -= segment.Filesz
			notes := make([]byte, segment.Filesz)
			place := io.NewSectionReader(file, int64(segment.Off), int64(segment.Filesz))
			if _, err := io.ReadFull(place, notes); err != nil {
				return nil, err
			}
			dump.Kernel = kernelRelease(notes)
		}
	}
	if end != uint64(size) {
		return nil, fmt.Errorf("%d of %d bytes", size, end)
	}
	return dump, nil
}

// kernelRelease returns the release in the description of a kernel. The guest
// controls it.
func kernelRelease(notes []byte) string {
	const maxSize = 64
	_, rest, _ := bytes.Cut(notes, []byte("OSRELEASE="))
	release, _, isComplete := bytes.Cut(rest, []byte("\n"))
	isUnprintable := func(character rune) bool { return character <= ' ' || character > '~' }
	if !isComplete || len(release) > maxSize || bytes.ContainsFunc(release, isUnprintable) {
		return ""
	}
	return string(release)
}
