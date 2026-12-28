package labtests

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/konradasb/kiln/sdk/go"
)

func TestAVMGoesOnFromSnapshots(t *testing.T) {
	h := newHost(t)
	first := h.launch("web")
	spec := h.spec("web", startAgent)
	spec.Memory.TrackChanges = true
	spec.Disks = append(spec.Disks, h.newDisk("data"))
	_, err := first.Run(h.ctx, spec)
	h.check(err)
	h.shell("web", "echo one > /tmp/count; echo one > /dev/vdb; sync")
	full, err := first.Snapshot(h.ctx, "web", h.path("full"), kiln.WithDisks())
	h.check(err)
	h.shell("web", "echo two > /tmp/count")
	_, err = first.Snapshot(h.ctx, "web", h.path("later"), kiln.ChangesSince(full.ID), kiln.WithDisks())
	h.check(err)

	for _, restored := range []struct {
		name, snapshot, count string
		options               []kiln.RestoreOption
	}{
		{"one", "full", "one", nil},
		{"two", "later", "two", []kiln.RestoreOption{
			kiln.WithParents(h.path("full")), kiln.WithMemoryLoaded(), kiln.Paused(),
		}},
	} {
		vmm := h.launch(restored.name)
		vm, err := vmm.Restore(h.ctx, h.path(restored.snapshot), append(restored.options,
			kiln.WithOverrides(kiln.Overrides{
				Name:  restored.name,
				Vsock: &kiln.VsockOverrides{Socket: h.path(restored.name + ".vsock")},
				Disks: map[string]kiln.DiskOverrides{
					"disk1": {Overlay: h.path(restored.name + ".overlay")},
				},
			}))...)
		h.check(err)
		if vm.State == kiln.StatePaused {
			_, err = vmm.Resume(h.ctx, restored.name)
			h.check(err)
		}
		h.expect(restored.name, "cat /tmp/count; busybox head -n 1 /dev/vdb", restored.count+"\none\n")
		if restored.snapshot == "full" {
			set, err := vmm.RecordWorkingSet(h.ctx, restored.name, h.path("full"))
			h.check(err)
			if set.Snapshot != full.ID || set.ReadSize == 0 {
				t.Errorf("got %+v", set)
			}
		}
	}
	h.expect("web", "cat /tmp/count", "two\n")
}

func TestACancelledSnapshotLeavesNoFiles(t *testing.T) {
	h := newHost(t)
	vmm := h.launch("web")
	_, err := vmm.Run(h.ctx, h.spec("web", startAgent))
	h.check(err)
	h.shell("web", "busybox dd if=/dev/urandom of=/tmp/data bs=1M count=40 2>/dev/null")
	directory := h.path("snapshot")
	isCancelled := false
	for wait := time.Millisecond; wait <= 20*time.Millisecond; wait += time.Millisecond {
		ctx, cancel := context.WithTimeout(h.ctx, wait)
		_, err := vmm.Snapshot(ctx, "web", directory)
		cancel()
		if err == nil {
			h.check(os.RemoveAll(directory))
			continue
		}
		isCancelled = true
		if !errors.Is(err, context.DeadlineExceeded) {
			t.Errorf("after %v: %v", wait, err)
		}
		if _, err := os.Stat(directory); !errors.Is(err, os.ErrNotExist) {
			t.Errorf("after %v: %s was not removed: %v", wait, directory, err)
		}
	}
	if !isCancelled {
		t.Error("no snapshot was cancelled")
	}
	h.expect("web", "echo runs", "runs\n")
	_, err = vmm.Snapshot(h.ctx, "web", directory)
	h.check(err)
}

func TestAForkGoesOnFromTheSameMoment(t *testing.T) {
	h := newHost(t)
	vmm := h.launch("web")
	spec := h.spec("web", startAgent)
	spec.Lifecycle.Forkable = true
	temporary := h.newDisk("temporary")
	temporary.Overlay, temporary.TemporaryOverlay = "", h.directory
	spec.Disks = append(spec.Disks, h.newDisk("data"), temporary)
	_, err := vmm.Run(h.ctx, spec)
	h.check(err)
	const read = "cat /tmp/name; busybox head -n 1 /dev/vdb; busybox head -n 1 /dev/vdc"
	write := func(name string) string {
		return strings.ReplaceAll("echo N > /tmp/name; echo N > /dev/vdb; echo N > /dev/vdc; sync", "N", name)
	}
	h.shell("web", write("web"))

	var children []kiln.Child
	for _, name := range []string{"a", "b"} {
		children = append(children, kiln.Child{
			Name: name, Socket: h.path(name + ".sock"), VsockSocket: h.path(name + ".vsock"),
		})
	}
	forks, err := vmm.Fork(h.ctx, "web", children)
	h.check(err)
	for _, child := range forks.Children {
		h.killLater(child)
	}
	if overlay := forks.VM.Spec.Disks[1].Overlay; overlay != h.path("data.overlay.1") {
		t.Error(overlay)
	}
	for _, name := range []string{"web", "a", "b"} {
		h.expect(name, read, "web\nweb\nweb\n")
	}
	h.shell("a", write("a"))
	h.expect("a", read, "a\na\na\n")
	h.expect("b", read, "web\nweb\nweb\n")
	h.expect("web", read, "web\nweb\nweb\n")

	// A child can be forked, and the names of its files are unused.
	grandchild := kiln.Child{Name: "c", Socket: h.path("c.sock"), VsockSocket: h.path("c.vsock")}
	forks, err = forks.Children[0].Fork(h.ctx, "a", []kiln.Child{grandchild}, kiln.Paused())
	h.check(err)
	h.killLater(forks.Children[0])
	vm, err := forks.Children[0].Resume(h.ctx, "c")
	h.check(err)
	if layers := len(vm.Spec.Disks[1].Layers); layers != 2 {
		t.Errorf("got %d layers", layers)
	}
	h.expect("c", read, "a\na\na\n")
}

// newDisk creates an empty disk with an overlay.
func (h host) newDisk(name string) kiln.Disk {
	h.Helper()
	file, err := os.Create(h.path(name))
	h.check(err)
	h.check(file.Truncate(int64(16 * kiln.MiB)))
	h.check(file.Close())
	return kiln.Disk{Path: h.path(name), Overlay: h.path(name + ".overlay")}
}

func TestNoChildIsLeftIfNobodyWaitsForIt(t *testing.T) {
	h := newHost(t)
	vmm := h.launch("web")
	spec := h.spec("web", startAgent)
	spec.Lifecycle.Forkable = true
	spec.Disks = append(spec.Disks, h.newDisk("data"))
	_, err := vmm.Run(h.ctx, spec)
	h.check(err)
	h.check(h.agent("web").Ready(h.ctx))
	// The VM, and the server of its rings.
	atStart := h.processes()

	children := []kiln.Child{
		{Name: "a", Socket: h.path("a.sock"), VsockSocket: h.path("a.vsock")},
		{Name: "b", Socket: h.path("b.sock"), VsockSocket: h.path("b.vsock")},
	}
	given, made := 0, 0
	for wait := time.Millisecond; wait <= 40*time.Millisecond; wait += time.Millisecond {
		ctx, cancel := context.WithTimeout(h.ctx, wait)
		forks, err := vmm.Fork(ctx, "web", children)
		cancel()
		if err == nil {
			made++
			for _, child := range forks.Children {
				h.check(child.Err)
				h.check(child.Delete(h.ctx, child.Name))
			}
		} else {
			given++
			if !errors.Is(err, context.DeadlineExceeded) {
				t.Errorf("after %v: %v", wait, err)
			}
		}
		for _, path := range []string{"a.sock", "a.vsock", "b.sock", "b.vsock"} {
			// The caller removes the files of children that were created.
			if err := os.Remove(h.path(path)); err == nil && forks == nil {
				t.Errorf("%s was not removed after %v", path, wait)
			}
		}
	}
	if given == 0 {
		t.Error("no fork was cancelled")
	}
	t.Logf("%d forks were given up, and %d made", given, made)
	for h.processes() > atStart {
		if h.ctx.Err() != nil {
			t.Fatalf("got %d processes", h.processes())
		}
		time.Sleep(10 * time.Millisecond)
	}
	h.shell("web", "true")
}

// processes returns the number of processes that run VMs of this test. A child
// has the arguments of its parent process.
func (h host) processes() int {
	h.Helper()
	paths, err := filepath.Glob("/proc/[0-9]*/cmdline")
	h.check(err)
	count := 0
	for _, path := range paths {
		// The process may have exited meanwhile.
		arguments, _ := os.ReadFile(path)
		if strings.Contains(string(arguments), h.directory) {
			count++
		}
	}
	return count
}
