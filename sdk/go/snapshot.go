package kiln

import (
	"context"
	"errors"
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"time"
)

// The files in a snapshot directory.
const (
	stateFile        = "state"
	memoryFile       = "memory"
	changedPagesFile = "changed-pages"
	workingSetFile   = "working-set"
	diskFilePrefix   = "disk-"
)

// maxSavedDiskID is the maximum length of the ID of a saved disk, in bytes.
const maxSavedDiskID = 200

// Snapshot describes a snapshot.
type Snapshot struct {
	// ID is the unique ID of the snapshot.
	ID string `json:"id"`

	// Parent is the ID of the parent, for an incremental snapshot.
	Parent string `json:"parent,omitempty"`

	// Kiln is the version of Kiln that created the snapshot.
	Kiln string `json:"kiln"`

	// Architecture is the architecture of the guest.
	Architecture string `json:"architecture"`

	// Created is the creation time.
	Created time.Time `json:"created"`

	// MemorySize is the length of the guest memory in the snapshot. For a VM
	// with a maximum memory size, it includes the range for more memory, which is
	// a multiple of 2 GiB. It can therefore exceed the maximum, but the unused
	// part takes no disk space.
	MemorySize ByteSize `json:"memory_size"`

	// Disks contains the IDs of the disks in the snapshot.
	Disks []string `json:"disks,omitempty"`
}

// createSnapshot is the request for a snapshot, in either files or a stream.
type createSnapshot struct {
	State       *passedFile           `json:"state,omitempty"`
	Memory      *passedFile           `json:"memory,omitempty"`
	Incremental *incremental          `json:"incremental,omitempty"`
	Disks       map[string]passedFile `json:"disks,omitempty"`
	Stream      *streamedSnapshot     `json:"stream,omitempty"`
}

// streamedSnapshot requests a snapshot in a single open file.
type streamedSnapshot struct {
	// Position is the position of the open file in the request. Without it, the
	// response contains the stream.
	Position *int     `json:"fd,omitempty"`
	Parent   string   `json:"parent,omitempty"`
	Disks    []string `json:"disks,omitempty"`
}

// incremental refers to the parent of an incremental snapshot.
type incremental struct {
	Parent       string     `json:"parent"`
	ChangedPages passedFile `json:"changed_pages"`
}

// snapshotOptions contains the options of a snapshot.
type snapshotOptions struct {
	parent    string
	withDisks bool
}

// SnapshotOption is an option of [Client.Snapshot] and [Client.StreamSnapshot].
type SnapshotOption func(*snapshotOptions)

// ChangesSince makes the snapshot incremental to the one with this ID, so that
// it contains only the changes since then. This must be the last snapshot of
// the VM, or the one that the VM was restored from if there is no later one. An
// incremental snapshot has a shorter pause and a smaller size. It requires
// [Memory.TrackChanges].
func ChangesSince(parent string) SnapshotOption {
	return func(o *snapshotOptions) { o.parent = parent }
}

// WithDisks includes the guest's writes to all disks with an overlay. The
// snapshot can then be restored while the original VM continues to run. By
// default, it contains only disks with a temporary overlay, which would
// otherwise be lost.
func WithDisks() SnapshotOption {
	return func(o *snapshotOptions) { o.withDisks = true }
}

// Snapshot saves a VM to a new directory. The guest runs while its memory and
// disks are copied, except for a short pause, and the snapshot contains the
// state at that pause. Snapshot returns when the snapshot is on disk.
// [Client.Restore] restores it in another process.
//
// This program creates the files and passes them to the process of the VM,
// which can therefore belong to another user or have no access to files. The
// files are removed if Snapshot fails or the context ends. The end of the context
// cancels the snapshot, and a VM that was paused for it resumes at once. A
// snapshot contains all secrets of the guest, so only this user can read it.
//
// The directory is always on the host of this program, even if the VM is on
// another host. A remote VM is paused until all data has arrived.
func (c *Client) Snapshot(
	ctx context.Context, name, directory string, options ...SnapshotOption,
) (snapshot *Snapshot, err error) {
	parent, disks, err := c.snapshotContent(ctx, name, options)
	if err != nil {
		return nil, err
	}

	if c.remote != nil {
		return c.requestStream(ctx, name, parent, disks, func(stream io.Reader) (*Snapshot, error) {
			return receiveSnapshot(stream, directory)
		})
	}

	// Each disk has a file, and so have the state and the memory.
	if err := checkFileCount(2 + len(disks)); err != nil {
		return nil, fmt.Errorf("kiln: cannot save the VM: %w", err)
	}
	files, err := newSnapshotDirectory(directory)
	if err != nil {
		return nil, err
	}
	defer func() { err = errors.Join(err, files.close(err == nil)) }()
	var passed passedFiles
	create := func(name string) passedFile { return passed.add(files.create(name)) }
	state, memory := create(stateFile), create(memoryFile)
	body := createSnapshot{State: &state, Memory: &memory, Disks: make(map[string]passedFile)}
	if parent != "" {
		body.Incremental = &incremental{Parent: parent, ChangedPages: create(changedPagesFile)}
	}
	for _, disk := range disks {
		body.Disks[disk] = create(diskFilePrefix + disk)
	}
	if err := files.sync(); err != nil {
		return nil, err
	}
	return do[Snapshot](ctx, c, request{
		method: http.MethodPost, path: vmPath(name, "snapshots"), body: body, files: passed,
	})
}

// StreamSnapshot writes a snapshot of a VM to a pipe, a stream socket or a
// regular file. The VM is paused until output has accepted all of the snapshot,
// and then resumes if it was running. The process of the VM writes to output
// directly.
//
// The reader can store the stream with "kiln snapshot receive", or restore it by a
// path such as "/dev/fd/5" with [Client.Restore]. If this fails or the context
// ends, the stream is incomplete, and both refuse it. A success does not mean that
// the reader has stored the snapshot.
//
// If the VM is on another host, this program writes to output.
//
// The caller closes output. A reader sees the end of a pipe only after that.
func (c *Client) StreamSnapshot(
	ctx context.Context, name string, output *os.File, options ...SnapshotOption,
) (*Snapshot, error) {
	parent, disks, err := c.snapshotContent(ctx, name, options)
	if err != nil {
		return nil, err
	}
	if c.remote != nil {
		return c.requestStream(ctx, name, parent, disks, func(stream io.Reader) (*Snapshot, error) {
			return copySnapshot(ctx, stream, output)
		})
	}
	var passed passedFiles
	file := passed.add(output)
	body := createSnapshot{
		Stream: &streamedSnapshot{Position: &file.Position, Parent: parent, Disks: disks},
	}
	return do[Snapshot](ctx, c, request{
		method: http.MethodPost, path: vmPath(name, "snapshots"), body: body, files: passed,
	})
}

// snapshotContent returns the parent of a new snapshot and the IDs of its
// disks.
func (c *Client) snapshotContent(
	ctx context.Context, name string, options []SnapshotOption,
) (parent string, disks []string, err error) {
	var chosen snapshotOptions
	for _, option := range options {
		option(&chosen)
	}
	vm, err := c.VM(ctx, name)
	if err != nil {
		return "", nil, err
	}
	for _, disk := range vm.Spec.Disks {
		if disk.TemporaryOverlay != "" || chosen.withDisks && disk.hasOverlay() {
			if !isUsableDiskID(disk.ID) {
				return "", nil, fmt.Errorf("%w: invalid disk ID %q", ErrInvalidResponse, disk.ID)
			}
			disks = append(disks, disk.ID)
		}
	}
	return chosen.parent, disks, nil
}

// isUsableDiskID returns whether a disk ID can be a part of a file name. It comes
// from the process of the VM, which a guest may have compromised, or from a stream.
func isUsableDiskID(id string) bool {
	return id != "" && len(id) <= maxSavedDiskID && !strings.ContainsAny(id, "/\x00")
}

// WorkingSet is the memory that a VM has accessed since it was restored.
type WorkingSet struct {
	// Snapshot is the ID of the snapshot that the VM was restored from.
	Snapshot string `json:"snapshot"`

	// ReadSize is the size of the memory that the VM has only read.
	ReadSize ByteSize `json:"read_size"`

	// WrittenSize is the size of the memory that the VM has written.
	WrittenSize ByteSize `json:"written_size"`
}

// recordWorkingSet is the request to record a working set.
type recordWorkingSet struct {
	Snapshot string     `json:"snapshot"`
	File     passedFile `json:"file"`
}

// RecordWorkingSet records the memory that a VM has accessed since it was
// restored from the snapshot in a directory, and adds this working set to the
// snapshot. It reduces the startup time of later restores. The VM continues to
// run.
//
// One recording is sufficient. Use a VM that was restored and has just
// performed the typical first operations of later VMs.
func (c *Client) RecordWorkingSet(
	ctx context.Context, name, directory string,
) (*WorkingSet, error) {
	if c.remote != nil {
		return nil, errFilesNotSent
	}
	header, err := readSnapshotHeader(directory)
	if err != nil {
		return nil, err
	}
	// The file becomes visible only when it is complete.
	path := filepath.Join(directory, workingSetFile)
	unfinished := path + ".unfinished"
	// An interrupted attempt leaves its file behind. This attempt needs a new one, because the name
	// can also be a link.
	err = os.Remove(unfinished)
	if err != nil && !errors.Is(err, os.ErrNotExist) {
		return nil, fmt.Errorf("kiln: cannot record a working set: %w", err)
	}
	file, err := os.OpenFile(unfinished, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0o600)
	if err != nil {
		return nil, fmt.Errorf("kiln: cannot record a working set: %w", err)
	}
	defer file.Close()
	var passed passedFiles
	body := recordWorkingSet{Snapshot: header.ID, File: passed.add(file)}
	set, err := do[WorkingSet](ctx, c, request{
		method: http.MethodPost, path: vmPath(name, "working-set"), body: body, files: passed,
	})
	if err != nil {
		return nil, errors.Join(err, removeIfSame(unfinished, file))
	}
	err = file.Sync()
	if err == nil && !isAt(unfinished, file) {
		err = fmt.Errorf("another program records one in %s", directory)
	}
	if err == nil {
		err = os.Rename(unfinished, path)
	}
	if err != nil {
		err = errors.Join(err, removeIfSame(unfinished, file))
		return nil, fmt.Errorf("kiln: cannot record a working set: %w", err)
	}
	return set, nil
}

// isAt returns whether a path still leads to an open file, and not to that of
// another program.
func isAt(path string, file *os.File) bool {
	own, err := file.Stat()
	if err != nil {
		return false
	}
	present, err := os.Lstat(path)
	return err == nil && os.SameFile(own, present)
}

// removeIfSame removes an open file, unless another program has replaced it.
func removeIfSame(path string, file *os.File) error {
	if !isAt(path, file) {
		return nil
	}
	return os.Remove(path)
}
