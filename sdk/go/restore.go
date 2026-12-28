package kiln

import (
	"context"
	"time"
)

// savedVM refers to a saved VM.
type savedVM struct {
	Path       string            `json:"path"`
	Parents    []string          `json:"parents,omitempty"`
	Files      map[string]string `json:"files,omitempty"`
	Memory     savedMemory       `json:"memory,omitzero"`
	DiskServer *LayerServer      `json:"disk_server,omitempty"`
	Overrides  Overrides         `json:"overrides,omitzero"`
	Clock      string            `json:"clock,omitempty"`
}

// savedMemory describes how the saved memory is loaded.
type savedMemory struct {
	Source    string `json:"source,omitempty"`
	Load      string `json:"load,omitempty"`
	Socket    string `json:"socket,omitempty"`
	TimeoutMS int64  `json:"timeout_ms,omitempty"`
}

// RestoreOption is an option of [Client.Restore].
type RestoreOption interface {
	applyToRestore(*createVM)
}

// restoreOption is an option that applies only to a restore.
type restoreOption func(*savedVM)

func (o restoreOption) applyToRestore(request *createVM) { o(request.Snapshot) }

// PausedOption is the type of [Paused], which applies to a restore and to a
// fork.
type PausedOption struct{}

func (PausedOption) applyToRestore(request *createVM) { request.Start = false }

// Paused leaves the VMs that [Client.Restore] or [Client.Fork] create paused,
// until [Client.Resume] is called.
func Paused() PausedOption {
	return PausedOption{}
}

// WithParents specifies the directories of all ancestors of an incremental
// snapshot, up to a full one, in any order. "/dev/fd/N" is an open directory of
// this program.
func WithParents(directories ...string) RestoreOption {
	return restoreOption(func(vm *savedVM) { vm.Parents = append(vm.Parents, directories...) })
}

// WithSnapshotFiles specifies open files of this program in place of files of the
// snapshot and its parents, for example if the user of the Kiln process cannot
// read these. Each key is the path of a file in one of the directories, such as
// "/snapshots/web/memory", and each value is an open file, such as "/dev/fd/5". The
// files must be regular ones that are open for reading only. Kiln opens all other
// files of the snapshots by their paths.
func WithSnapshotFiles(files map[string]string) RestoreOption {
	return restoreOption(func(vm *savedVM) { vm.Files = files })
}

// OverridesOption is the type of [WithOverrides], which applies to a restore and
// to a migration.
type OverridesOption struct{ overrides Overrides }

func (o OverridesOption) applyToRestore(request *createVM) {
	request.Snapshot.Overrides = o.overrides
}

func (o OverridesOption) applyToMigration(migration *migration) { migration.overrides = o.overrides }

// WithOverrides specifies the settings that differ from those of the saved or
// migrated VM.
func WithOverrides(overrides Overrides) OverridesOption {
	return OverridesOption{overrides}
}

// WithMemoryLoaded loads all memory before the guest runs. The snapshot can
// then be deleted after the restore. By default, each page is loaded on first
// access. The guest then runs immediately, and the snapshot must stay unchanged
// during the lifetime of the VM.
func WithMemoryLoaded() RestoreOption {
	return restoreOption(func(vm *savedVM) { vm.Memory.Load = "eager" })
}

// WithMemoryServer loads the memory from a memory server, which listens on a
// Unix socket and implements the memory server protocol. "/dev/fd/N" is an open
// connection of this program to the server. The directory of the
// snapshot then needs only the file "state". If the server takes longer than
// the timeout to deliver a page that the guest waits for, the VM is killed.
// Zero means the default of Kiln, which is one minute.
func WithMemoryServer(socket string, timeout time.Duration) RestoreOption {
	return restoreOption(func(vm *savedVM) {
		vm.Memory.Source = "server"
		vm.Memory.Socket = socket
		vm.Memory.TimeoutMS = timeout.Milliseconds()
	})
}

// WithDiskServer reads the disks in the snapshot and its parents from a disk
// server on demand, which implements the disk server protocol. Their directories
// then need not contain the files of the disks. The file of the disk "root" in the
// snapshot ID is the image "ID/disk-root" of the server. The VM and its later
// snapshots need these images as long as they exist.
func WithDiskServer(server LayerServer) RestoreOption {
	return restoreOption(func(vm *savedVM) { vm.DiskServer = &server })
}

// WithClockContinued continues the clock of the guest from the time of the
// snapshot. Its wall clock is then behind until the guest sets it. By default,
// the clock is correct, as if the guest had been paused.
func WithClockContinued() RestoreOption {
	return restoreOption(func(vm *savedVM) { vm.Clock = "continue" })
}

// Restore restores a VM from the snapshot in a directory, whose path must be
// absolute. The process of this client must not have a VM yet.
//
// The VM has the name and the paths of the saved one, except for those in
// [WithOverrides]. A snapshot can be restored any number of times, if each VM
// has its own overlays, networks and sockets.
//
// In place of a directory, the path can be that of a file or a named pipe with a
// stream of [Client.StreamSnapshot]. "/dev/fd/N" is an open directory or file of
// this program. A stream must be a full snapshot in which each disk has a temporary
// overlay, and is read to its end before the VM exists.
func (c *Client) Restore(
	ctx context.Context, directory string, options ...RestoreOption,
) (*VM, error) {
	body := createVM{Snapshot: &savedVM{Path: directory}, Start: true}
	for _, option := range options {
		option.applyToRestore(&body)
	}
	return c.create(ctx, body)
}
