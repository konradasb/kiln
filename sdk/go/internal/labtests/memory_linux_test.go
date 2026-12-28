package labtests

import (
	"bytes"
	"context"
	"errors"
	"io"
	"math"
	"os"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/konradasb/kiln/sdk/go"
	"github.com/konradasb/kiln/sdk/go/memoryserver"
)

// chunkSize is the chunk size of the memory servers in these tests.
const chunkSize = int64(2 * kiln.MiB)

// memoryOf serves the memory of a full snapshot. A chunk of zeros is sent as
// such. Every second other chunk is sent as a file, and the rest as bytes.
func memoryOf(vm memoryserver.VM, file *os.File, fetched *atomic.Int32) *memoryserver.Memory {
	return &memoryserver.Memory{
		Size: vm.MemoryBytes, ChunkSize: chunkSize,
		Fetch: func(_ context.Context, index int) (memoryserver.Chunk, error) {
			fetched.Add(1)
			offset := int64(index) * chunkSize
			data := make([]byte, chunkSize)
			if _, err := file.ReadAt(data, offset); err != nil && err != io.EOF {
				return memoryserver.Chunk{}, err
			}
			switch {
			case bytes.Count(data, []byte{0}) == len(data):
				return memoryserver.Zeros(), nil
			case index%2 == 0:
				return memoryserver.File(file, offset, nil), nil
			default:
				return memoryserver.Bytes(data), nil
			}
		},
	}
}

func TestAMemoryServerGivesAVMItsMemory(t *testing.T) {
	h := newHost(t)
	first := h.launch("web")
	_, err := first.Run(h.ctx, h.spec("web", startAgent))
	h.check(err)
	h.shell("web", "busybox seq 100000 > /tmp/numbers")
	sum := h.shell("web", "busybox md5sum /tmp/numbers")
	snapshot, err := first.Snapshot(h.ctx, "web", h.path("saved"))
	h.check(err)
	// Kiln cannot access the memory file itself.
	h.check(os.Rename(h.path("saved/memory"), h.path("memory")))
	file, err := os.Open(h.path("memory"))
	h.check(err)
	defer file.Close()

	var fetched atomic.Int32
	lost := errors.New("the store has lost it")
	server := memoryserver.Server{
		Open: func(_ context.Context, vm memoryserver.VM) (*memoryserver.Memory, error) {
			if vm.Snapshot != snapshot.ID {
				t.Errorf("the VM requested snapshot %s", vm.Snapshot)
			}
			memory := memoryOf(vm, file, &fetched)
			if fetched.Load() > 0 {
				memory.Fetch = func(context.Context, int) (memoryserver.Chunk, error) {
					return memoryserver.Chunk{}, lost
				}
			}
			return memory, nil
		},
	}
	listener, err := memoryserver.Listen(h.path("memory.sock"))
	h.check(err)
	ctx, stop := context.WithCancel(h.ctx)
	served := make(chan error, 1)
	go func() { served <- server.Serve(ctx, listener) }()
	defer func() {
		stop()
		h.check(<-served)
	}()

	restore := func(name string) (*kiln.Process, error) {
		vmm := h.launch(name)
		_, err := vmm.Restore(h.ctx, h.path("saved"), kiln.WithMemoryServer(h.path("memory.sock"), patience),
			kiln.WithOverrides(kiln.Overrides{
				Name:  name,
				Vsock: &kiln.VsockOverrides{Socket: h.path(name + ".vsock")},
			}))
		return vmm, err
	}
	vmm, err := restore("again")
	h.check(err)
	vm, err := vmm.VM(h.ctx, "again")
	h.check(err)
	if vm.Memory.State != kiln.MemoryRestoring || vm.Memory.Missing == 0 {
		t.Errorf("got the memory state %+v", vm.Memory)
	}
	h.expect("again", "busybox md5sum /tmp/numbers", sum)
	// This command accesses all memory, so the remaining chunks arrive first.
	_, err = vmm.Snapshot(h.ctx, "again", h.path("saved-again"))
	h.check(err)
	for event, err := range vmm.Events(h.ctx, "again", 0) {
		h.check(err)
		if event.Type == kiln.EventMemoryRestored {
			break
		}
	}
	vm, err = vmm.VM(h.ctx, "again")
	h.check(err)
	if vm.Memory.State != kiln.MemoryResident || vm.Memory.Missing != 0 {
		t.Errorf("got the memory state %+v", vm.Memory)
	}
	if chunks := int32(int64(128*kiln.MiB) / chunkSize); fetched.Load() > chunks {
		t.Errorf("fetched %d chunks, want %d", fetched.Load(), chunks)
	}

	// The next VM fails, and reports the reason.
	vmm, err = restore("lost")
	if err == nil {
		var stop *kiln.Stop
		stop, err = vmm.Wait(h.ctx, "lost")
		h.check(err)
		if stop.Problem == nil {
			t.Fatalf("got %+v", stop)
		}
		err = stop.Problem
	}
	if !errors.Is(err, kiln.ErrMemoryNotServed) || !strings.Contains(err.Error(), lost.Error()) {
		t.Errorf("got %v", err)
	}
}

func TestAVMSurvivesTheRestartOfItsMemoryServer(t *testing.T) {
	h := newHost(t)
	first := h.launch("web")
	_, err := first.Run(h.ctx, h.spec("web", startAgent))
	h.check(err)
	h.shell("web", "busybox seq 100000 > /tmp/numbers")
	sum := h.shell("web", "busybox md5sum /tmp/numbers")
	_, err = first.Snapshot(h.ctx, "web", h.path("saved"))
	h.check(err)
	h.check(os.Rename(h.path("saved/memory"), h.path("memory")))
	file, err := os.Open(h.path("memory"))
	h.check(err)
	defer file.Close()

	// The first server provides only a part of the memory. Its other fetches wait
	// for its end.
	const provided = 5
	var fetched atomic.Int32
	serve := func(limit int32) (stop func()) {
		server := memoryserver.Server{
			Open: func(_ context.Context, vm memoryserver.VM) (*memoryserver.Memory, error) {
				memory := memoryOf(vm, file, &fetched)
				memory.Identity = vm.Snapshot
				fetch := memory.Fetch
				memory.Fetch = func(ctx context.Context, index int) (memoryserver.Chunk, error) {
					chunk, err := fetch(ctx, index)
					if fetched.Load() > limit {
						<-ctx.Done()
						return memoryserver.Chunk{}, ctx.Err()
					}
					return chunk, err
				}
				return memory, nil
			},
		}
		listener, err := memoryserver.Listen(h.path("memory.sock"))
		h.check(err)
		ctx, cancel := context.WithCancel(h.ctx)
		served := make(chan error, 1)
		go func() { served <- server.Serve(ctx, listener) }()
		return func() {
			cancel()
			h.check(<-served)
		}
	}
	stop := serve(provided)
	restarted := make(chan func(), 1)
	go func() {
		defer close(restarted)
		for fetched.Load() <= provided {
			time.Sleep(time.Millisecond)
		}
		stop()
		time.Sleep(300 * time.Millisecond)
		restarted <- serve(math.MaxInt32)
	}()
	vmm := h.launch("again")
	_, err = vmm.Restore(h.ctx, h.path("saved"), kiln.WithMemoryServer(h.path("memory.sock"), patience),
		kiln.WithOverrides(kiln.Overrides{
			Name:  "again",
			Vsock: &kiln.VsockOverrides{Socket: h.path("again.vsock")},
		}))
	h.check(err)
	if stop := <-restarted; stop != nil {
		defer stop()
	}
	h.expect("again", "busybox md5sum /tmp/numbers", sum)
	// This command accesses all memory.
	_, err = vmm.Snapshot(h.ctx, "again", h.path("saved-again"))
	h.check(err)
}
