package kiln

import (
	"context"
	"errors"
	"fmt"
	"net/http"
	"os"
	"path/filepath"
)

// The documents of the requests to merge the layers of a disk.
type (
	useMergedLayer struct {
		Count int        `json:"count"`
		Path  string     `json:"path"`
		Layer passedFile `json:"layer"`
	}
	mergeUnlistedLayers struct {
		File passedFile `json:"file"`
	}
)

// LayerCounts has the numbers of the layers of a disk at the start of a merge.
type LayerCounts struct {
	// Listed is the number of layers in the spec of the disk. They are below the
	// merged layer.
	Listed int `json:"listed"`
	// Unlisted is the number of layers in the file.
	Unlisted int `json:"unlisted"`
}

// UseMergedLayer replaces the lowest count layers of the disk with this ID with
// the merged layer in a file, and returns the VM. The content of the disk stays
// the same. The spec of the VM requires [Lifecycle.Forkable], and the guest is
// paused during the replacement.
//
// The command "kiln disk merge" creates such a file from the lowest layers in
// the spec, also while the VM is running. The file can also contain the layers of
// [Client.MergeUnlistedLayers].
func (c *Client) UseMergedLayer(
	ctx context.Context, name, disk string, count int, merged string,
) (*VM, error) {
	if c.remote != nil {
		return nil, errFilesNotSent
	}
	path, err := filepath.Abs(merged)
	if err != nil {
		return nil, fmt.Errorf("kiln: cannot open the merged layer: %w", err)
	}
	vm, err := c.VM(ctx, name)
	if err != nil {
		return nil, err
	}
	flags := 0
	for _, current := range vm.Spec.Disks {
		if current.ID == disk {
			flags = current.openFlags()
		}
	}
	file, err := os.OpenFile(path, os.O_RDONLY|flags, 0)
	if err != nil {
		return nil, fmt.Errorf("kiln: cannot open the merged layer: %w", err)
	}
	defer file.Close()
	var passed passedFiles
	body := useMergedLayer{Count: count, Path: path, Layer: passed.add(file)}
	return do[VM](ctx, c, request{
		method: http.MethodPut, path: vmPath(name, "disks", disk, "merged-layer"), body: body,
		files: passed,
	})
}

// MergeUnlistedLayers merges the layers of a disk that its spec does not contain
// into a new file, and returns the numbers of the layers. They are former
// temporary overlays, which have no path, or come from a snapshot below a
// temporary overlay. The spec of the VM requires [Lifecycle.Forkable]. The guest
// is paused briefly at the start, and runs during the merge.
//
// If the spec contains no layers, [Client.UseMergedLayer] can replace the layers
// with this file. Otherwise, merge the file with the layers in the spec first.
// The command "kiln disk merge --vm" performs all steps.
//
// Only the current user can read the file. No file remains after an error, or if
// the disk has no such layers.
func (c *Client) MergeUnlistedLayers(
	ctx context.Context, name, disk, merged string,
) (*LayerCounts, error) {
	if c.remote != nil {
		return nil, errFilesNotSent
	}
	file, err := os.OpenFile(merged, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0o600)
	if err != nil {
		return nil, fmt.Errorf("kiln: cannot create the merged layer: %w", err)
	}
	defer file.Close()
	var passed passedFiles
	body := mergeUnlistedLayers{File: passed.add(file)}
	counts, err := do[LayerCounts](ctx, c, request{
		method: http.MethodPost, path: vmPath(name, "disks", disk, "unlisted-layers"), body: body,
		files: passed,
	})
	if err != nil || counts.Unlisted == 0 {
		err = errors.Join(err, os.Remove(merged))
	}
	if err != nil {
		return nil, err
	}
	return counts, nil
}
