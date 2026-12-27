package memoryserver_test

import (
	"context"
	"log"
	"os"
	"os/signal"
	"path/filepath"

	"github.com/konradasb/kiln/sdk/go/memoryserver"
)

// This server reads the memory of full snapshots from a directory that the
// hosts share. Each snapshot is in a subdirectory with its ID.
func Example() {
	server := memoryserver.Server{
		Open: func(ctx context.Context, vm memoryserver.VM) (*memoryserver.Memory, error) {
			file, err := os.Open(filepath.Join("/shared", filepath.Base(vm.Snapshot), "memory"))
			if err != nil {
				return nil, err
			}
			context.AfterFunc(ctx, func() { file.Close() })
			const chunkSize = 2 << 20
			return &memoryserver.Memory{
				Size:      vm.MemoryBytes,
				ChunkSize: chunkSize,
				Fetch: func(_ context.Context, index int) (memoryserver.Chunk, error) {
					return memoryserver.File(file, int64(index)*chunkSize, nil), nil
				},
			}, nil
		},
	}
	listener, err := memoryserver.Listen("/run/memory.sock")
	if err != nil {
		log.Fatal(err)
	}
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt)
	defer stop()
	if err := server.Serve(ctx, listener); err != nil {
		log.Fatal(err)
	}
}
