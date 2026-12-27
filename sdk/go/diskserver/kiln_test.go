package diskserver

import (
	"context"
	"os"
	"slices"
	"testing"

	"github.com/konradasb/kiln/sdk/go/internal/fakekiln"
	"github.com/konradasb/kiln/sdk/go/internal/messagesocket"
)

// pieceSize is the piece size of the images in these tests.
const pieceSize = minPieceSize

// helloImage is the first message of a VM.
const helloImage = `{"hello":{"versions":[1,2],"image":"debian"}}`

// fakeKiln is the client end of a connection.
type fakeKiln struct {
	*fakekiln.Kiln[toKiln]
	t *testing.T
}

// connect makes a server serve a VM that has not sent a message.
func connect(t *testing.T, ctx context.Context, server *Server) *fakeKiln {
	observe := func(message toKiln, file *os.File) error {
		if (message.Welcome == nil) != (file == nil) {
			t.Errorf("got %+v with the file %v", message, file)
		}
		return nil
	}
	serve := func(connection messagesocket.Connection) error { return server.serve(ctx, connection) }
	return &fakeKiln{Kiln: fakekiln.Connect(t, observe, serve), t: t}
}

// attach connects a VM to an image, and waits for the welcome.
func attach(t *testing.T, image *Image) *fakeKiln {
	t.Helper()
	kiln := connect(t, t.Context(), serving(image))
	kiln.Say(helloImage)
	expected := welcome{Version: 1, DiskBytes: image.source.Size, PieceBytes: image.source.PieceSize}
	if answer := kiln.Hear().Welcome; answer == nil || *answer != expected {
		t.Fatalf("got %+v, want %+v", answer, expected)
	}
	return kiln
}

// want requests pieces.
func (k *fakeKiln) want(first, count int64) {
	k.Want(first*pieceSize, count*pieceSize)
}

// hearReady waits until this number of pieces is ready, and returns them in
// ascending order.
func (k *fakeKiln) hearReady(count int) []int {
	k.t.Helper()
	var pieces []int
	for len(pieces) < count {
		message := k.Hear()
		if message.Ready == nil {
			k.t.Fatalf("got %+v, want ready pieces", message)
		}
		first := message.Ready.Position / pieceSize
		for index := first; index*pieceSize < message.Ready.Position+message.Ready.Size; index++ {
			pieces = append(pieces, int(index))
		}
	}
	slices.Sort(pieces)
	return pieces
}

// numbered is the source of a disk in which every byte of a piece is the number
// of the piece.
func numbered(pieces int) Source {
	return Source{
		Size: int64(pieces) * pieceSize, PieceSize: pieceSize,
		Fetch: func(_ context.Context, index int) ([]byte, error) { return piece(index), nil },
	}
}

// piece returns the content of a numbered piece.
func piece(index int) []byte {
	return slices.Repeat([]byte{byte(index)}, pieceSize)
}

// imageOf returns an image with an empty cache file.
func imageOf(t *testing.T, source Source) *Image {
	t.Helper()
	cache, err := os.CreateTemp(t.TempDir(), "")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { cache.Close() })
	image, err := NewImage(cache, source)
	if err != nil {
		t.Fatal(err)
	}
	return image
}

// serving returns a server for one image.
func serving(image *Image) *Server {
	return &Server{Open: func(context.Context, string) (*Image, error) { return image, nil }}
}
