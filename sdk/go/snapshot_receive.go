package kiln

import (
	"context"
	"errors"
	"fmt"
	"io"
	"net/http"
	"os"
	"time"
)

// requestStream requests a snapshot as the response, and has a function read it.
func (c *Client) requestStream(
	ctx context.Context, name, parent string, disks []string,
	read func(io.Reader) (*Snapshot, error),
) (*Snapshot, error) {
	body := createSnapshot{Stream: &streamedSnapshot{Parent: parent, Disks: disks}}
	response, err := c.send(ctx, request{
		method: http.MethodPost, path: vmPath(name, "snapshots"), body: body,
	})
	if err != nil {
		return nil, err
	}
	defer response.Body.Close()
	snapshot, err := read(response.Body)
	if err != nil && ctx.Err() != nil {
		return nil, context.Cause(ctx)
	}
	return snapshot, err
}

// receiveSnapshot stores a stream in a new directory. No directory is left if this
// fails.
func receiveSnapshot(input io.Reader, directory string) (snapshot *Snapshot, err error) {
	stream, err := openSnapshotStream(input)
	if err != nil {
		return nil, err
	}
	files, err := newSnapshotDirectory(directory)
	if err != nil {
		return nil, err
	}
	defer func() { err = errors.Join(err, files.close(err == nil)) }()
	if err := stream.readFiles(&directorySink{directory: files}); err != nil {
		return nil, err
	}
	if err := files.syncFiles(); err != nil {
		return nil, err
	}
	// "state" makes the snapshot complete, so it is written after the others are on
	// disk.
	state := files.create(stateFile)
	if files.err == nil {
		_, files.err = state.Write(stream.state)
	}
	if err := files.syncFiles(); err != nil {
		return nil, err
	}
	return stream.header.snapshot(), nil
}

// copySnapshot writes a stream to a file, and verifies that it is complete.
func copySnapshot(ctx context.Context, input io.Reader, output *os.File) (*Snapshot, error) {
	copied := &copyingReader{input: input, output: contextWriter{ctx, output}}
	stream, err := openSnapshotStream(copied)
	if err == nil {
		err = stream.readFiles(discardingSink{})
	}
	if copied.outputError != nil {
		return nil, fmt.Errorf("kiln: cannot write the snapshot: %w", copied.outputError)
	}
	if err != nil {
		return nil, err
	}
	return stream.header.snapshot(), nil
}

// contextWriter writes to a file until a context ends. The reader of a pipe may
// have stopped, which must not block the writer for longer.
type contextWriter struct {
	ctx    context.Context
	output *os.File
}

// writePatience is the time in which a write must end after its deadline. Only a
// write to a file without deadlines takes longer, such as os.Stdout.
const writePatience = 100 * time.Millisecond

func (w contextWriter) Write(data []byte) (int, error) {
	type result struct {
		size int
		err  error
	}
	written := make(chan result, 1)
	go func() {
		size, err := w.output.Write(data)
		written <- result{size, err}
	}()
	select {
	case result := <-written:
		return result.size, result.err
	case <-w.ctx.Done():
	}
	_ = w.output.SetWriteDeadline(time.Unix(1, 0))
	defer func() { _ = w.output.SetWriteDeadline(time.Time{}) }()
	select {
	case result := <-written:
		return result.size, result.err
	case <-time.After(writePatience):
		// The write ends with the pipe. Nothing else uses the data after this error.
		return 0, context.Cause(w.ctx)
	}
}

// snapshot returns what the API says about a snapshot with this header.
func (h *snapshotHeader) snapshot() *Snapshot {
	snapshot := &Snapshot{
		ID: h.ID, Parent: h.Parent, Kiln: h.Kiln, Architecture: h.Architecture,
		Created: h.Created, MemorySize: ByteSize(h.MemorySize),
	}
	for _, disk := range h.Disks {
		snapshot.Disks = append(snapshot.Disks, disk.ID)
	}
	return snapshot
}

// directorySink stores the files of a stream in a directory.
type directorySink struct {
	directory *snapshotDirectory
	current   *os.File
}

func (s *directorySink) beginFile(name string, size int64) error {
	s.current = s.directory.create(name)
	if s.directory.err != nil {
		return notStored(s.directory.err)
	}
	return notStored(s.current.Truncate(size))
}

func (s *directorySink) writeData(position int64, data []byte) error {
	_, err := s.current.WriteAt(data, position)
	return notStored(err)
}

// notStored returns the error for a file that cannot be written, if there is one.
func notStored(err error) error {
	if err == nil {
		return nil
	}
	return fmt.Errorf("kiln: cannot make a snapshot: %w", err)
}

// discardingSink only has a stream verified.
type discardingSink struct{}

func (discardingSink) beginFile(string, int64) error { return nil }
func (discardingSink) writeData(int64, []byte) error { return nil }

// copyingReader writes everything that is read from the input to the output as
// well.
type copyingReader struct {
	input       io.Reader
	output      io.Writer
	outputError error
}

func (r *copyingReader) Read(data []byte) (int, error) {
	count, err := r.input.Read(data)
	if _, r.outputError = r.output.Write(data[:count]); r.outputError != nil {
		return 0, r.outputError
	}
	return count, err
}
