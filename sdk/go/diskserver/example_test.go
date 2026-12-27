package diskserver_test

import (
	"context"
	"fmt"
	"log"
	"os"
	"os/signal"
	"path/filepath"

	"github.com/konradasb/kiln/sdk/go/diskserver"
)

// This server reads the pieces of one image from a directory that the hosts
// share. Each piece is a file with the number of the piece.
func Example() {
	const pieceSize = 1 << 20
	cache, err := os.OpenFile("/var/cache/debian.raw", os.O_RDWR|os.O_CREATE, 0o600)
	if err != nil {
		log.Fatal(err)
	}
	defer cache.Close()
	image, err := diskserver.NewImage(cache, diskserver.Source{
		Size:      4 << 30,
		PieceSize: pieceSize,
		Fetch: func(_ context.Context, index int) ([]byte, error) {
			return os.ReadFile(filepath.Join("/shared/debian", fmt.Sprint(index)))
		},
		ReadAhead: 4,
	})
	if err != nil {
		log.Fatal(err)
	}
	server := diskserver.Server{
		Open: func(_ context.Context, name string) (*diskserver.Image, error) {
			if name != "debian" {
				return nil, fmt.Errorf("the image %q does not exist", name)
			}
			return image, nil
		},
	}
	listener, err := diskserver.Listen("/run/disks.sock")
	if err != nil {
		log.Fatal(err)
	}
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt)
	defer stop()
	if err := server.Serve(ctx, listener); err != nil {
		log.Fatal(err)
	}
}
