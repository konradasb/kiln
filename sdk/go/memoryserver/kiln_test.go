package memoryserver

import (
	"context"
	"os"
	"slices"
	"testing"

	"github.com/konradasb/kiln/sdk/go/internal/fakekiln"
	"github.com/konradasb/kiln/sdk/go/internal/messagesocket"
)

// fakeKiln is the client end of a connection.
type fakeKiln struct {
	*fakekiln.Kiln[toKiln]
	t *testing.T
	// contents receives the content of each offer.
	contents chan []byte
}

// offer is an offer of the server with its content.
type offer struct {
	*provide
	data []byte
}

// connect makes a server serve a VM that has not sent a message.
func connect(t *testing.T, ctx context.Context, server *Server) *fakeKiln {
	contents := make(chan []byte, 100)
	observe := func(message toKiln, file *os.File) error {
		if message.Provide == nil {
			return nil
		}
		data := make([]byte, message.Provide.Size)
		_, err := file.ReadAt(data, message.Provide.Offset)
		contents <- data
		return err
	}
	serve := func(connection messagesocket.Connection) error { return serve(ctx, connection, server) }
	return &fakeKiln{Kiln: fakekiln.Connect(t, observe, serve), t: t, contents: contents}
}

// greet sends hello, and waits for the response.
func (k *fakeKiln) greet(memory int64, window int) {
	k.t.Helper()
	k.Say(`{"hello":{"versions":[1,2],"snapshot":"5f","memory_bytes":%d,"window":%d}}`, memory, window)
	if answer := k.Hear(); answer.Welcome == nil || answer.Welcome.Version != version {
		k.t.Fatalf("got %+v, want welcome", answer)
	}
}

// take reports that the VM has accepted an offer.
func (k *fakeKiln) take(id uint64) {
	k.Say(`{"taken":{"id":%d}}`, id)
}

// hearOffer waits for an offer.
func (k *fakeKiln) hearOffer() offer {
	k.t.Helper()
	message := k.Hear()
	if message.Provide == nil {
		k.t.Fatalf("got %+v, want an offer", message)
	}
	return offer{provide: message.Provide, data: <-k.contents}
}

// hearFailure waits until the server reports a failure.
func (k *fakeKiln) hearFailure() string {
	k.t.Helper()
	message := k.Hear()
	if message.Failed == nil {
		k.t.Fatalf("got %+v, want a failure", message)
	}
	return message.Failed.Message
}

// numbered is a memory in which every byte of a chunk is the number of the
// chunk.
func numbered(chunks int) *Memory {
	return &Memory{
		Size: int64(chunks) * pageSize, ChunkSize: pageSize,
		Fetch: func(_ context.Context, index int) (Chunk, error) { return Bytes(page(index)), nil },
	}
}

// page returns the data of a numbered chunk.
func page(index int) []byte {
	return slices.Repeat([]byte{byte(index)}, pageSize)
}

// serving returns a server for one memory.
func serving(memory *Memory) *Server {
	return &Server{Open: func(context.Context, VM) (*Memory, error) { return memory, nil }}
}
