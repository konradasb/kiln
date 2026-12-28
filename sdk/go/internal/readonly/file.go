// Package readonly opens the files that a server passes to VM processes. A VM
// process is untrusted, because its guest may have taken it over. It must not be
// able to change a file that other VMs use.
package readonly

import "os"

// writableByOthers contains the write permissions of the group and of all other
// users.
const writableByOthers = 0o022

// Reopen opens a file again for reading. The result has its own status flags,
// such as O_DIRECT, which a process can change for all users of a descriptor.
func Reopen(file *os.File) (*os.File, error) {
	return reopen(file)
}

// Protect removes the write permissions of all users except the owner. Without
// this, a process with a descriptor for reading can open the file for writing
// through /proc, even if the file has no path. Files from memfd_create have
// these permissions by default.
func Protect(file *os.File) error {
	status, err := file.Stat()
	if err != nil {
		return err
	}
	if status.Mode()&writableByOthers == 0 {
		return nil
	}
	return file.Chmod(status.Mode() &^ writableByOthers)
}
