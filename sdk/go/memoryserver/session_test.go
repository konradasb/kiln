package memoryserver

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"slices"
	"strings"
	"sync/atomic"
	"testing"
	"testing/synctest"

	"github.com/konradasb/kiln/sdk/go/internal/messagesocket"
)

func TestWantedChunksAreProvided(t *testing.T) {
	kiln := connect(t, t.Context(), serving(numbered(8)))
	kiln.greet(8*pageSize, 64)
	kiln.Want(2*pageSize, 3*pageSize)
	var got []int64
	for range 3 {
		offer := kiln.hearOffer()
		index := offer.Position / pageSize
		if offer.Size != pageSize || !bytes.Equal(offer.data, page(int(index))) {
			t.Errorf("chunk %d has %d bytes that are not its own", index, offer.Size)
		}
		got = append(got, index)
		kiln.take(offer.ID)
	}
	if slices.Sort(got); !slices.Equal(got, []int64{2, 3, 4}) {
		t.Errorf("got the chunks %v", got)
	}
	// The chunk is already present.
	kiln.Want(3*pageSize, pageSize)
	kiln.HearNothing()
	kiln.Say(`{"complete":{}}`)
	if err := kiln.End(); err != nil {
		t.Error(err)
	}
}

func TestTheLastChunkMayBeShort(t *testing.T) {
	memory := numbered(0)
	memory.Size, memory.ChunkSize = 5*pageSize, 4*pageSize
	memory.Fetch = func(_ context.Context, index int) (Chunk, error) {
		return Bytes(bytes.Repeat([]byte{7}, 4*pageSize)), nil
	}
	kiln := connect(t, t.Context(), serving(memory))
	kiln.greet(memory.Size, 64)
	kiln.Want(4*pageSize, pageSize)
	offer := kiln.hearOffer()
	if offer.Position != 4*pageSize || offer.Size != pageSize {
		t.Errorf("got %+v", offer)
	}
}

func TestZerosNeedNoFile(t *testing.T) {
	memory := numbered(6)
	memory.IsZero = func(index int) bool { return index != 2 && index != 4 }
	memory.Fetch = func(context.Context, int) (Chunk, error) { return Zeros(), nil }
	kiln := connect(t, t.Context(), serving(memory))
	kiln.greet(memory.Size, 1)
	for _, expected := range []part{{0, 2 * pageSize}, {3 * pageSize, pageSize}, {5 * pageSize, pageSize}} {
		if zeros := kiln.Hear().Zeros; zeros == nil || *zeros != expected {
			t.Errorf("got %+v, want %+v", zeros, expected)
		}
	}
	// Zeros do not count towards the window.
	kiln.Want(0, memory.Size)
	for _, position := range []int64{2 * pageSize, 4 * pageSize} {
		if zeros := kiln.Hear().Zeros; zeros == nil || zeros.Position != position {
			t.Errorf("got %+v, want zeros at %d", zeros, position)
		}
	}
	kiln.HearNothing()
}

func TestWhatIsWantedOvertakesWhatIsExpected(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		fetch := make(chan int)
		memory := numbered(20)
		memory.Ahead = []int{9, 8, 7, 6}
		memory.Fetch = func(_ context.Context, index int) (Chunk, error) {
			fetch <- index
			return Bytes(page(index)), nil
		}
		server := serving(memory)
		server.Parallel = 2
		kiln := connect(t, t.Context(), server)
		kiln.greet(memory.Size, 64)
		kiln.Say(`{"soon":{"ranges":[{"position":4096,"size":8192},{"position":32768,"size":4096}]}}`)
		kiln.Want(15*pageSize, pageSize)
		kiln.Want(7*pageSize, pageSize)
		// Chunk 9 is being fetched, because no other information was available at
		// first, and so is chunk 15.
		synctest.Wait()
		first := []int{<-fetch, <-fetch}
		if slices.Sort(first); !slices.Equal(first, []int{9, 15}) {
			t.Errorf("got %v first", first)
		}
		// The next chunks are the wanted ones, the expected ones, and the rest of the
		// list.
		rest := map[int]int{}
		for place := range 5 {
			synctest.Wait()
			rest[<-fetch] = place
		}
		if len(rest) != 5 || rest[7] > 1 || rest[1] > rest[2] || rest[2] > rest[8] || rest[8] > rest[6] {
			t.Errorf("got the remaining chunks at %v", rest)
		}
		kiln.Disconnect()
		if err := kiln.End(); err != nil {
			t.Error(err)
		}
	})
}

func TestItIsSaidWhatTheGuestWaitedFor(t *testing.T) {
	memory := numbered(8)
	memory.ChunkSize, memory.Size = 2*pageSize, 16*pageSize
	memory.Ahead = []int{7}
	memory.Fetch = func(context.Context, int) (Chunk, error) { return Zeros(), nil }
	var waited []int
	memory.Waited = func(index int) { waited = append(waited, index) }
	kiln := connect(t, t.Context(), serving(memory))
	kiln.greet(memory.Size, 64)
	kiln.Want(6*pageSize, pageSize)
	kiln.Want(7*pageSize, pageSize)
	kiln.Want(0, 3*pageSize)
	for range 4 {
		kiln.Hear()
	}
	kiln.Say(`{"complete":{}}`)
	if err := kiln.End(); err != nil {
		t.Error(err)
	}
	if !slices.Equal(waited, []int{3, 0, 1}) {
		t.Errorf("the server waited for %v", waited)
	}
}

func TestTheWindowIsKept(t *testing.T) {
	memory := numbered(10)
	kiln := connect(t, t.Context(), serving(memory))
	kiln.greet(memory.Size, 3)
	kiln.Want(0, memory.Size)
	var offered []uint64
	for range 3 {
		offered = append(offered, kiln.hearOffer().ID)
	}
	kiln.HearNothing()
	kiln.take(offered[1])
	kiln.hearOffer()
	kiln.HearNothing()
}

func TestAFileIsReleasedOnceItIsTaken(t *testing.T) {
	file, err := os.CreateTemp(t.TempDir(), "")
	if err != nil {
		t.Fatal(err)
	}
	defer file.Close()
	if _, err := file.WriteAt(page(5), 100); err != nil {
		t.Fatal(err)
	}
	var released atomic.Int32
	memory := numbered(3)
	memory.Fetch = func(context.Context, int) (Chunk, error) {
		return File(file, 100, func() { released.Add(1) }), nil
	}
	kiln := connect(t, t.Context(), serving(memory))
	kiln.greet(memory.Size, 64)
	kiln.Want(0, 2*pageSize)
	offer := kiln.hearOffer()
	if !bytes.Equal(offer.data, page(5)) {
		t.Error("the file has other data")
	}
	kiln.hearOffer()
	kiln.HearNothing()
	if count := released.Load(); count != 0 {
		t.Errorf("%d chunks were released early", count)
	}
	kiln.take(offer.ID)
	kiln.Disconnect()
	if err := kiln.End(); err != nil {
		t.Errorf("an early end of the VM returned %v", err)
	}
	if count := released.Load(); count != 2 {
		t.Errorf("%d of 2 chunks were released", count)
	}
}

func TestFetchingStopsWhenTheVMIsGone(t *testing.T) {
	fetching := make(chan struct{})
	memory := numbered(3)
	memory.Fetch = func(ctx context.Context, _ int) (Chunk, error) {
		close(fetching)
		<-ctx.Done()
		return Chunk{}, ctx.Err()
	}
	kiln := connect(t, t.Context(), serving(memory))
	kiln.greet(memory.Size, 64)
	kiln.Want(0, pageSize)
	<-fetching
	kiln.Disconnect()
	if err := kiln.End(); err != nil {
		t.Error(err)
	}
}

func TestOpeningStopsWhenTheVMIsGone(t *testing.T) {
	kiln := connect(t, t.Context(), &Server{Open: func(ctx context.Context, _ VM) (*Memory, error) {
		<-ctx.Done()
		return nil, ctx.Err()
	}})
	kiln.Say(`{"hello":{"versions":[1],"snapshot":"5f","memory_bytes":4096,"window":64}}`)
	kiln.Disconnect()
	if err := kiln.End(); err != nil {
		t.Error(err)
	}
}

func TestTheVMHearsWhyItGetsNoMemory(t *testing.T) {
	broken := errors.New("the store is gone")
	hello := `{"hello":{"versions":[1],"snapshot":"5f","memory_bytes":8192,"window":64}}`
	fetching := func(chunk Chunk, err error) *Memory {
		return &Memory{Size: 2 * pageSize, ChunkSize: pageSize, Ahead: []int{1},
			Fetch: func(context.Context, int) (Chunk, error) { return chunk, err }}
	}
	for name, test := range map[string]struct {
		memory  *Memory
		opening error
		say     []string
		failure string
	}{
		"open fails":   {opening: broken, say: []string{hello}, failure: "the store is gone"},
		"no memory":    {say: []string{hello}, failure: "does not exist"},
		"another size": {memory: numbered(3), say: []string{hello}, failure: "12288 bytes"},
		"fetch fails":  {memory: fetching(Chunk{}, broken), say: []string{hello}, failure: "chunk 1: the store is gone"},
		"the store disconnects": {memory: fetching(Chunk{}, fmt.Errorf("read a chunk: %w", io.EOF)), say: []string{hello},
			failure: "chunk 1: read a chunk: EOF"},
		"a forgotten case": {memory: fetching(Chunk{}, nil), say: []string{hello}, failure: "neither chunk 1"},
		"too little data":  {memory: fetching(Bytes([]byte{1}), nil), say: []string{hello}, failure: "1 bytes instead of 4096"},
		"no hello":         {say: []string{`{"complete":{}}`}, failure: "not `hello`"},
		"a later version": {say: []string{`{"hello":{"versions":[3],"memory_bytes":4096,"window":1}}`},
			failure: "only 1 and 2"},
		"no identity": {memory: numbered(1), say: []string{`{"hello":{"versions":[2],"memory_bytes":4096,"window":1}}`},
			failure: "its memory has no identity"},
		"a long identity":   {memory: named(strings.Repeat("5", 257)), say: []string{hello}, failure: "at most 256 bytes"},
		"a binary identity": {memory: named("\xff"), say: []string{hello}, failure: "valid UTF-8"},
		"no window":         {say: []string{`{"hello":{"versions":[1],"memory_bytes":4096}}`}, failure: "window of 0"},
		"no JSON":           {say: []string{`hello`}, failure: "invalid message"},
		"two messages":      {say: []string{`{"complete":{},"taken":{"id":1}}`}, failure: "2 fields"},
		"a new message":     {say: []string{`{"goodbye":{}}`}, failure: "unknown message"},
		"hello again":       {memory: numbered(2), say: []string{hello, hello}, failure: "second `hello`"},
		"never offered":     {memory: numbered(2), say: []string{hello, `{"taken":{"id":9}}`}, failure: "unknown offer 9"},
		"half a page": {memory: numbered(2), say: []string{hello, `{"want":{"position":0,"size":2048}}`},
			failure: "2048 bytes at 0 is invalid"},
		"half a present page": {memory: numbered(2),
			say:     []string{hello, `{"present":{"ranges":[{"position":0,"size":2048}]}}`},
			failure: "2048 bytes at 0 is invalid"},
		"beyond the end": {memory: numbered(2), say: []string{hello, `{"want":{"position":8192,"size":4096}}`},
			failure: "4096 bytes at 8192 is invalid"},
		"far beyond the end": {memory: numbered(2),
			say:     []string{hello, `{"soon":{"ranges":[{"position":4096,"size":9223372036854771712}]}}`},
			failure: "at 4096 is invalid"},
	} {
		t.Run(name, func(t *testing.T) {
			kiln := connect(t, t.Context(), &Server{
				Open: func(context.Context, VM) (*Memory, error) { return test.memory, test.opening },
			})
			for _, message := range test.say {
				kiln.Say("%s", message)
			}
			answer := kiln.Hear()
			if answer.Welcome != nil {
				answer = kiln.Hear()
			}
			if answer.Failed == nil || !strings.Contains(answer.Failed.Message, test.failure) {
				t.Errorf("the VM received %+v", answer.Failed)
			}
			if err := kiln.End(); err == nil || !strings.Contains(err.Error(), test.failure) {
				t.Errorf("the server returned %v", err)
			}
		})
	}
}

func TestAServerThatStopsSaysSo(t *testing.T) {
	ctx, cancel := context.WithCancelCause(t.Context())
	kiln := connect(t, ctx, serving(numbered(2)))
	kiln.greet(2*pageSize, 64)
	cancel(errors.New("this host is drained"))
	if failure := kiln.hearFailure(); failure != "this host is drained" {
		t.Error(failure)
	}
	if err := kiln.End(); err == nil {
		t.Error("no error, although memory is missing")
	}
}

// named returns a memory of two chunks with an identity.
func named(identity string) *Memory {
	memory := numbered(2)
	memory.Identity = identity
	return memory
}

func TestAnIdentitySelectsTheVersionWithReconnections(t *testing.T) {
	for _, test := range []struct {
		versions, identity, welcome string
	}{
		{"[1,2]", "5f", `{"version":2,"memory_bytes":8192,"identity":"5f"}`},
		{"[2]", "5f", `{"version":2,"memory_bytes":8192,"identity":"5f"}`},
		// Kiln 1.0 supports only the first version.
		{"[1]", "5f", `{"version":1}`},
		{"[1,2]", "", `{"version":1}`},
	} {
		kiln := connect(t, t.Context(), serving(named(test.identity)))
		kiln.Say(`{"hello":{"versions":%s,"memory_bytes":8192,"window":64}}`, test.versions)
		if welcome, err := json.Marshal(kiln.Hear().Welcome); err != nil || string(welcome) != test.welcome {
			t.Errorf("got %s for the versions %s, want %s", welcome, test.versions, test.welcome)
		}
	}
}

func TestAServerThatStopsLeavesAVMWithAnIdentityToTheNextOne(t *testing.T) {
	// The server stops while it opens the memory, or later.
	for _, opens := range []bool{false, true} {
		ctx, cancel := context.WithCancel(t.Context())
		opening := make(chan struct{})
		kiln := connect(t, ctx, &Server{Open: func(ctx context.Context, _ VM) (*Memory, error) {
			if !opens {
				close(opening)
				<-ctx.Done()
				return nil, ctx.Err()
			}
			return named("5f"), nil
		}})
		kiln.Say(`{"hello":{"versions":[2],"memory_bytes":8192,"window":64}}`)
		if opens {
			kiln.Hear()
		} else {
			<-opening
		}
		cancel()
		// A message would remain unread, and the end would report it.
		if err := kiln.End(); err != nil {
			t.Error(err)
		}
		kiln.HearNothing()
	}
}

func TestAVMThatHasNotSentAMessageIsLeftToTheNextServer(t *testing.T) {
	ctx, cancel := context.WithCancel(t.Context())
	kiln := connect(t, ctx, serving(named("5f")))
	cancel()
	// A message would remain unread, and the end would report it.
	if err := kiln.End(); err != nil {
		t.Error(err)
	}
	kiln.HearNothing()
}

func TestPresentChunksAreNotFetched(t *testing.T) {
	memory := named("5f")
	// The last chunk has one page.
	memory.Size, memory.ChunkSize = 9*pageSize, 2*pageSize
	memory.Fetch = func(_ context.Context, index int) (Chunk, error) {
		return Bytes(bytes.Repeat(page(index), 2)), nil
	}
	kiln := connect(t, t.Context(), serving(memory))
	kiln.greet(memory.Size, 64)
	// Chunks 0 and 4 are complete, and the guest has half of the chunks 1 and 3.
	kiln.Say(`{"present":{"ranges":[{"position":0,"size":12288},{"position":28672,"size":8192}]}}`)
	kiln.Want(0, memory.Size)
	var got []int64
	for range 3 {
		got = append(got, kiln.hearOffer().Position/pageSize)
	}
	if slices.Sort(got); !slices.Equal(got, []int64{2, 4, 6}) {
		t.Errorf("got the pages %v", got)
	}
	kiln.HearNothing()
}

func TestALongErrorIsCut(t *testing.T) {
	kiln := connect(t, t.Context(), &Server{Open: func(context.Context, VM) (*Memory, error) {
		return nil, errors.New(strings.Repeat("no ", messagesocket.MaxMessageSize))
	}})
	kiln.Say(`{"hello":{"versions":[1],"memory_bytes":4096,"window":1}}`)
	if failure := kiln.hearFailure(); len(failure) != messagesocket.MaxFailureSize {
		t.Errorf("the failure has %d bytes", len(failure))
	}
}
