package kiln

import (
	"errors"
	"io/fs"
	"os"
	"sync"
)

// overlayUses contains the overlays of the current calls of AddDisk, by their
// absolute paths.
//
// AddDisk creates a missing overlay, and removes it if the VM refuses the disk.
// Another goroutine can add a disk with the same overlay meanwhile. It finds the
// file, and its VM can accept the disk, whose data would be lost with the file.
// The last call therefore removes the overlay, and only if no VM has used it.
var overlayUses = struct {
	sync.Mutex
	byPath map[string]*overlayUse
}{byPath: make(map[string]*overlayUse)}

// overlayState is what calls have done with an overlay.
type overlayState struct {
	// isNew means that a call has created the file, and isUsed that a VM uses it, or
	// may use it.
	isNew, isUsed bool
}

// overlayUse is the use of an overlay by one or more calls.
type overlayUse struct {
	path  string
	calls int
	state overlayState
}

// beginOverlayUse begins the use of an overlay, before the file is opened.
func beginOverlayUse(path string) *overlayUse {
	overlayUses.Lock()
	defer overlayUses.Unlock()
	use := overlayUses.byPath[path]
	if use == nil {
		use = &overlayUse{path: path}
		overlayUses.byPath[path] = use
	}
	use.calls++
	return use
}

// end ends the use of an overlay by one call. The last call removes a new file
// without content. A VM writes to the file as soon as it accepts the disk, so a
// file with content belongs to a VM of another program.
func (u *overlayUse) end(state overlayState) error {
	// Another call waits until the file is removed, and then creates another.
	overlayUses.Lock()
	defer overlayUses.Unlock()
	u.calls--
	u.state.isNew = u.state.isNew || state.isNew
	u.state.isUsed = u.state.isUsed || state.isUsed
	if u.calls > 0 {
		return nil
	}
	delete(overlayUses.byPath, u.path)
	if !u.state.isNew || u.state.isUsed {
		return nil
	}
	status, err := os.Stat(u.path)
	if err == nil && status.Size() == 0 {
		err = os.Remove(u.path)
	}
	if errors.Is(err, fs.ErrNotExist) {
		return nil
	}
	return err
}
