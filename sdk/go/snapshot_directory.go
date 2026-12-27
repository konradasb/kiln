package kiln

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"
)

// snapshotDirectory is the new directory of a snapshot. The process of a VM
// cannot open files, so this program creates them with its own privileges.
type snapshotDirectory struct {
	path  string
	files []*os.File
	err   error
}

// newSnapshotDirectory creates the directory, which only this user can access.
func newSnapshotDirectory(path string) (*snapshotDirectory, error) {
	if err := os.Mkdir(path, 0o700); err != nil {
		return nil, fmt.Errorf("kiln: cannot make a snapshot: %w", err)
	}
	return &snapshotDirectory{path: path}, nil
}

// create creates a file. sync returns any error.
func (d *snapshotDirectory) create(name string) *os.File {
	path := filepath.Join(d.path, name)
	file, err := os.OpenFile(path, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0o600)
	if err != nil {
		d.err = errors.Join(d.err, err)
		return nil
	}
	d.files = append(d.files, file)
	return file
}

// sync synchronizes the directory entries of the files to the disk. This takes
// some milliseconds, during which the VM still runs, because the snapshot has
// not been requested yet.
func (d *snapshotDirectory) sync() error {
	err := d.err
	for _, path := range []string{d.path, filepath.Dir(d.path)} {
		if err == nil {
			err = syncDirectory(path)
		}
	}
	if err != nil {
		return fmt.Errorf("kiln: cannot make a snapshot: %w", err)
	}
	return nil
}

// syncFiles synchronizes the files and their directory entries to the disk.
func (d *snapshotDirectory) syncFiles() error {
	for _, file := range d.files {
		if d.err == nil {
			d.err = file.Sync()
		}
	}
	return d.sync()
}

// close closes the files, and removes the directory unless it is kept.
func (d *snapshotDirectory) close(keep bool) error {
	var err error
	for _, file := range d.files {
		file.Close()
		if !keep {
			err = errors.Join(err, os.Remove(file.Name()))
		}
	}
	if !keep {
		err = errors.Join(err, os.Remove(d.path))
	}
	return err
}

// syncDirectory synchronizes the entries of a directory to the disk.
func syncDirectory(path string) error {
	directory, err := os.Open(path)
	if err != nil {
		return err
	}
	return errors.Join(directory.Sync(), directory.Close())
}
