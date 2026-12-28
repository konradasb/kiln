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
			// The ID comes from the VM process, which is untrusted.
			file, err := os.OpenInRoot("/shared", filepath.Join(vm.Snapshot, "memory"))
			if err != nil {
				return nil, err
			}
			context.AfterFunc(ctx, func() { file.Close() })
			status, err := file.Stat()
			if err != nil {
				return nil, err
			}
			const chunkSize = 2 << 20
			return &memoryserver.Memory{
				Size:      status.Size(),
				ChunkSize: chunkSize,
				// The file never changes, so the ID identifies its content.
				Identity: vm.Snapshot,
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
