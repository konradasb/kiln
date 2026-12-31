package kiln

import (
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
)

// copyDestination creates the files that a guest sends, without trusting any
// name.
//
// All files in a copied directory are created through an [os.Root] of that
// directory. A guest therefore cannot send a link first, and then a file
// through the link to another location.
type copyDestination struct {
	// parent is the directory of the copy, whose name is name.
	parent *os.Root
	name   string
	// copied is the copy itself, once it is a directory.
	copied *os.Root
	// hasStarted is whether the guest has sent a file.
	hasStarted bool
	// file receives the next content.
	file *os.File
	// size limits the content of all files and the number of entries.
	size sizeLimit
}

// copiedEntrySize is the size that each entry in a copied directory counts, which
// is the block size of common filesystems. Without it, a guest could create an
// unlimited number of empty files.
const copiedEntrySize = 4 * KiB

// newCopyDestination prepares a copy to a path. If the path is an existing
// directory, the copy is created in it with this name.
func newCopyDestination(path, name string, maxSize ByteSize) (*copyDestination, error) {
	directory := path
	if info, err := os.Stat(path); err != nil || !info.IsDir() {
		if name, err = copyName(path); err != nil {
			return nil, err
		}
		directory = filepath.Dir(withoutEnding(path))
	}
	parent, err := os.OpenRoot(directory)
	if err != nil {
		return nil, fmt.Errorf("kiln: %w", err)
	}
	return &copyDestination{parent: parent, name: name, size: newSizeLimit(maxSize)}, nil
}

// add creates the next file, directory or link. It replaces an existing file or
// link, and adds to an existing directory.
func (d *copyDestination) add(entry copiedEntry) error {
	if err := d.closeFile(); err != nil {
		return err
	}
	for _, name := range entry.Path {
		if !isEntryName(name) {
			return fmt.Errorf("%w: invalid file name %q", ErrAgentProtocol, name)
		}
	}
	root, path := d.parent, d.name
	if len(entry.Path) > 0 {
		if d.size.take(copiedEntrySize) < copiedEntrySize {
			return d.size.exceeded("a copy")
		}
		root, path = d.copied, filepath.Join(entry.Path...)
	}
	if root == nil {
		return fmt.Errorf("%w: file in an unknown directory", ErrAgentProtocol)
	}
	if err := d.make(root, path, entry); err != nil {
		return fmt.Errorf("kiln: cannot copy to %s: %w", filepath.Join(root.Name(), path), err)
	}
	d.hasStarted = true
	return nil
}

// make creates an entry in a directory.
func (d *copyDestination) make(root *os.Root, path string, entry copiedEntry) error {
	// The setuid, setgid and sticky bits are removed.
	mode := fs.FileMode(entry.Mode) & fs.ModePerm
	switch entry.Kind {
	case entryDirectory:
		// The owner must be able to add the next entries.
		if err := makeDirectory(root, path, mode|0o700); err != nil {
			return err
		}
		if len(entry.Path) > 0 {
			return nil
		}
		if d.copied != nil {
			d.copied.Close()
		}
		var err error
		d.copied, err = root.OpenRoot(path)
		return err
	case entryFile:
		err := removeOld(root, path)
		if err == nil {
			d.file, err = root.OpenFile(path, os.O_WRONLY|os.O_CREATE|os.O_EXCL, mode)
		}
		return err
	case entryLink:
		// The next copy to the same path would follow the link.
		if len(entry.Path) == 0 {
			return fmt.Errorf("%w: symbolic link in place of the copy", ErrAgentProtocol)
		}
		if err := removeOld(root, path); err != nil {
			return err
		}
		return root.Symlink(entry.Target, path)
	default:
		return fmt.Errorf("%w: unknown file type %q", ErrAgentProtocol, entry.Kind)
	}
}

// write writes the next bytes of the current file.
func (d *copyDestination) write(content []byte) error {
	if d.file == nil {
		return fmt.Errorf("%w: content without a file", ErrAgentProtocol)
	}
	permitted := content[:d.size.take(ByteSize(len(content)))]
	if _, err := d.file.Write(permitted); err != nil {
		return fmt.Errorf("kiln: %w", err)
	}
	if len(permitted) < len(content) {
		return d.size.exceeded("a copy")
	}
	return nil
}

// closeFile closes the current file. The host may report a write error only at
// this point.
func (d *copyDestination) closeFile() error {
	if d.file == nil {
		return nil
	}
	err := d.file.Close()
	d.file = nil
	if err != nil {
		return fmt.Errorf("kiln: %w", err)
	}
	return nil
}

// close closes all open files.
func (d *copyDestination) close() error {
	err := d.closeFile()
	if d.copied != nil {
		d.copied.Close()
	}
	d.parent.Close()
	return err
}

// makeDirectory creates a directory, unless a directory exists that is not a
// link.
func makeDirectory(root *os.Root, path string, mode fs.FileMode) error {
	err := root.Mkdir(path, mode)
	if !errors.Is(err, fs.ErrExist) {
		return err
	}
	info, err := root.Lstat(path)
	if err != nil {
		return err
	}
	if !info.IsDir() {
		return errors.New("the path exists and is not a directory")
	}
	return nil
}

// removeOld removes a file or link that a new entry replaces. Other hard links
// to the file keep their content, and devices and pipes are not written to.
func removeOld(root *os.Root, path string) error {
	info, err := root.Lstat(path)
	if errors.Is(err, fs.ErrNotExist) {
		return nil
	}
	if err != nil {
		return err
	}
	if info.IsDir() {
		return errors.New("the path is an existing directory")
	}
	return root.Remove(path)
}
