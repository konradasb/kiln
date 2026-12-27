package labtests

import (
	"context"
	"os"
	"path/filepath"
	"sync/atomic"
	"testing"

	"github.com/konradasb/kiln/sdk/go"
	"github.com/konradasb/kiln/sdk/go/diskserver"
)

// pieceSize is the piece size of the disk server in this test.
const pieceSize = int64(64 * kiln.KiB)

func TestAVMBootsFromADiskServer(t *testing.T) {
	h := newHost(t)
	original, err := os.Open(filepath.Join(h.lab, rootDiskFile))
	h.check(err)
	defer original.Close()
	status, err := original.Stat()
	h.check(err)
	cache, err := os.Create(h.path("cache"))
	h.check(err)
	defer cache.Close()

	var fetched atomic.Int64
	image, err := diskserver.NewImage(cache, diskserver.Source{
		Size: status.Size(), PieceSize: pieceSize, ReadAhead: 1,
		Fetch: func(_ context.Context, index int) ([]byte, error) {
			position := int64(index) * pieceSize
			content := make([]byte, min(pieceSize, status.Size()-position))
			fetched.Add(int64(len(content)))
			_, err := original.ReadAt(content, position)
			return content, err
		},
	})
	h.check(err)
	server := diskserver.Server{
		Open: func(_ context.Context, name string) (*diskserver.Image, error) {
			if name != "root" {
				t.Errorf("the VM requested the image %q", name)
			}
			return image, nil
		},
	}
	// serve starts a server, and returns a function that stops it.
	serve := func() func() {
		listener, err := diskserver.Listen(h.path("disks.sock"))
		h.check(err)
		ctx, stop := context.WithCancel(h.ctx)
		served := make(chan error, 1)
		go func() { served <- server.Serve(ctx, listener) }()
		return func() {
			stop()
			h.check(<-served)
		}
	}
	stop := serve()

	spec := h.spec("web", startAgent)
	spec.Disks = append(spec.Disks, spec.Disks[0])
	spec.Disks[0].Path = h.path("disks.sock")
	spec.Disks[0].Server = &kiln.DiskServer{Image: "root"}
	vmm := h.launch("web")
	_, err = vmm.Run(h.ctx, spec)
	h.check(err)
	h.shell("web", "true")
	if size := fetched.Load(); size == 0 || size >= status.Size()/2 {
		t.Errorf("the boot fetched %d of %d bytes", size, status.Size())
	}

	// The VM connects to the next server, which continues with the same image.
	stop()
	stop = serve()
	defer func() { stop() }()
	want := h.shell("web", "busybox md5sum </dev/vdb")
	h.expect("web", "busybox md5sum </dev/vda", want)
	if size := fetched.Load(); size != status.Size() {
		t.Errorf("fetched %d bytes in total, want %d", size, status.Size())
	}
}
