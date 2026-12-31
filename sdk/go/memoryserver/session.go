package memoryserver

import (
	"context"
	"errors"
	"fmt"
	"iter"
	"log/slog"
	"os"
	"slices"
	"sync"

	"github.com/konradasb/kiln/sdk/go/internal/callback"
	"github.com/konradasb/kiln/sdk/go/internal/fetchqueue"
	"github.com/konradasb/kiln/sdk/go/internal/messagesocket"
	"github.com/konradasb/kiln/sdk/go/internal/readonly"
)

// maxWindow is the maximum number of chunks that are being fetched or offered.
// Each can be an open file. Kiln requests this window. A larger one would allow
// a VM to keep more files of the server open.
const maxWindow = 64

// session provides one VM with its memory. A single goroutine owns its state.
// Other goroutines wait for packets and chunks, and send them to it.
type session struct {
	connection messagesocket.Connection
	log        *slog.Logger
	memory     *Memory
	// wanted contains the chunks that the guest waits for, oldest first, with some
	// that are already being fetched. queue contains those to prefetch.
	wanted fetchqueue.Runs
	queue  *fetchqueue.Queue
	// waited contains whether the guest has waited for each chunk.
	waited []bool
	// parallel is the maximum number of concurrent fetches. window is the maximum
	// number of chunks that are being fetched or offered.
	parallel, window int

	// fetchers contains the fetching goroutines, and fetched receives their
	// results.
	fetchers sync.WaitGroup
	fetched  chan fetched
	// fetching is the number of current fetches. ahead is the number of those that
	// prefetch.
	fetching, ahead int

	// offers contains the chunks that Kiln has not taken yet, by offer ID.
	offers map[uint64]Chunk
	lastID uint64
}

// fetched is the result of a fetch.
type fetched struct {
	index int
	ahead bool
	chunk Chunk
	err   error
}

// serve provides a VM with its memory until the VM has received all of it or
// has ended. It then closes the connection.
func serve(ctx context.Context, connection messagesocket.Connection, server *Server) error {
	// returns is whether the VM connects to the next server when this one ends.
	// Until its first message, the VM may be one that has lost another server.
	returns := true
	conversation := func(ctx context.Context, received <-chan []byte) error {
		return converse(ctx, connection, server, received, &returns)
	}
	return messagesocket.Hold(ctx, connection, server.Log, conversation, func(err error) any {
		if returns && ctx.Err() != nil {
			// After this message, the VM would not connect again.
			return nil
		}
		return toKiln{Failed: messagesocket.Failure(err)}
	})
}

// converse exchanges messages with a VM. It returns nil after the VM has
// received all of its memory. It sets returns to whether the VM connects to the
// next server if the conversation ends early.
func converse(
	ctx context.Context, connection messagesocket.Connection, server *Server, received <-chan []byte, returns *bool,
) error {
	message, err := messagesocket.Next[fromKiln](ctx, received)
	if err != nil {
		return err
	}
	hello := message.Hello
	switch {
	case message.Failed != nil:
		return messagesocket.InPacket(fmt.Errorf("Kiln failed: %s", message.Failed.Message))
	case hello == nil:
		return errors.New("the first message is not `hello`")
	case !slices.Contains(hello.Versions, firstVersion) && !slices.Contains(hello.Versions, reconnectionVersion):
		return fmt.Errorf("the protocol versions %v are not supported, only %d and %d",
			hello.Versions, firstVersion, reconnectionVersion)
	case hello.MemoryBytes <= 0 || hello.MemoryBytes%pageSize != 0:
		return fmt.Errorf("invalid memory size of %d bytes", hello.MemoryBytes)
	case hello.Window <= 0:
		return fmt.Errorf("invalid window of %d offers", hello.Window)
	}
	*returns = slices.Contains(hello.Versions, reconnectionVersion)
	vm := VM{Snapshot: hello.Snapshot, MemoryBytes: hello.MemoryBytes}
	memory, err := server.Open(ctx, vm)
	if err != nil {
		return err
	}
	if err := memory.check(vm); err != nil {
		return err
	}
	agreed, err := agree(hello.Versions, memory)
	if err != nil {
		return err
	}
	*returns = agreed.Version == reconnectionVersion
	if err := connection.Send(toKiln{Welcome: agreed}, nil); err != nil {
		return err
	}
	parallel, chunks := server.parallel(), memory.chunks()
	s := session{
		connection: connection,
		log:        server.Log,
		memory:     memory,
		queue:      fetchqueue.New(chunks),
		waited:     make([]bool, chunks),
		parallel:   parallel,
		window:     min(hello.Window, maxWindow),
		fetched:    make(chan fetched, parallel),
		offers:     make(map[uint64]Chunk),
	}
	return s.run(ctx, received)
}

// agree selects the newest possible version of the protocol. The version with
// reconnections requires an identity.
func agree(versions []int, memory *Memory) (*welcome, error) {
	switch {
	case memory.Identity != "" && slices.Contains(versions, reconnectionVersion):
		return &welcome{Version: reconnectionVersion, MemoryBytes: memory.Size, Identity: memory.Identity}, nil
	case slices.Contains(versions, firstVersion):
		return &welcome{Version: firstVersion}, nil
	default:
		return nil, errors.New("the VM has connected again, but its memory has no identity")
	}
}

// run processes messages after the handshake.
func (s *session) run(ctx context.Context, received <-chan []byte) error {
	ctx, cancel := context.WithCancel(ctx)
	defer s.end()
	defer cancel()
	if err := s.sayZeros(); err != nil {
		return err
	}
	for _, index := range s.memory.Ahead {
		s.queue.Expect(index)
	}
	for {
		s.fetch(ctx)
		select {
		case <-ctx.Done():
			return context.Cause(ctx)
		case found := <-s.fetched:
			s.fetching--
			if found.ahead {
				s.ahead--
			}
			if err := s.offer(found); err != nil {
				return err
			}
		case packet := <-received:
			message, err := messagesocket.Parse[fromKiln](packet)
			if err != nil {
				return messagesocket.InPacket(err)
			}
			if message.Complete != nil {
				return nil
			}
			if err := s.answer(message); err != nil {
				return messagesocket.InPacket(err)
			}
		}
	}
}

// end waits for running fetches, and releases all chunks.
func (s *session) end() {
	s.fetchers.Wait()
	close(s.fetched)
	for found := range s.fetched {
		found.chunk.done()
	}
	for _, chunk := range s.offers {
		chunk.done()
	}
}

// sayZeros reports all chunks that are known to contain only zeros.
func (s *session) sayZeros() error {
	if s.memory.IsZero == nil {
		return nil
	}
	chunks := s.memory.chunks()
	for first := 0; first < chunks; first++ {
		end := first
		for end < chunks && s.memory.IsZero(end) {
			s.queue.Skip(end)
			end++
		}
		if end == first {
			continue
		}
		zeros := s.memory.part(first, end-first)
		if err := s.connection.Send(toKiln{Zeros: &zeros}, nil); err != nil {
			return err
		}
		// The chunk at end is not known to be zero.
		first = end
	}
	return nil
}

// answer processes a message.
func (s *session) answer(message fromKiln) error {
	switch {
	case message.Want != nil:
		chunks, err := s.memory.overlapping(*message.Want)
		if err != nil {
			return err
		}
		for index := chunks.first; index < chunks.end; index++ {
			s.want(index)
		}
		return nil
	case message.Soon != nil:
		return s.expect(message.Soon.Ranges)
	case message.Present != nil:
		return s.skip(message.Present.Ranges)
	case message.Taken != nil:
		chunk, known := s.offers[message.Taken.ID]
		if !known {
			return fmt.Errorf("the VM took the unknown offer %d", message.Taken.ID)
		}
		delete(s.offers, message.Taken.ID)
		chunk.done()
		return nil
	case message.Failed != nil:
		return fmt.Errorf("Kiln failed: %s", message.Failed.Message)
	default:
		return errors.New("unexpected second `hello`")
	}
}

// want requests a chunk that the guest waits for.
func (s *session) want(index int) {
	// Each chunk is fetched once, so a later request changes nothing.
	if s.waited[index] {
		return
	}
	s.waited[index] = true
	s.wanted.Add(index)
	if s.memory.Waited != nil {
		s.memory.Waited(index)
	}
}

// expect gives the chunks in these ranges priority over earlier ones to
// prefetch.
func (s *session) expect(ranges []part) error {
	expected, err := chunksOf(ranges, s.memory.overlapping)
	if err != nil {
		return err
	}
	// Two ranges can share a chunk, but do not overlap. The limit ends the work for
	// a message with many long ranges.
	s.queue.Prefer(firstChunks(expected, s.memory.chunks()+len(ranges)))
	return nil
}

// skip excludes the chunks that the guest already has completely.
func (s *session) skip(ranges []part) error {
	present, err := chunksOf(ranges, s.memory.within)
	if err != nil {
		return err
	}
	// The ranges do not overlap. The limit ends the work for a message in which they
	// do.
	for index := range firstChunks(present, s.memory.chunks()) {
		s.queue.Skip(index)
	}
	return nil
}

// chunksOf returns the chunks of each range.
func chunksOf(ranges []part, chunksOf func(part) (chunkRange, error)) ([]chunkRange, error) {
	all := make([]chunkRange, 0, len(ranges))
	for _, part := range ranges {
		chunks, err := chunksOf(part)
		if err != nil {
			return nil, err
		}
		all = append(all, chunks)
	}
	return all, nil
}

// firstChunks returns the chunks of these ranges, up to a number of chunks.
func firstChunks(ranges []chunkRange, limit int) iter.Seq[int] {
	return func(yield func(int) bool) {
		count := 0
		for _, chunks := range ranges {
			for index := chunks.first; index < chunks.end; index++ {
				if count == limit || !yield(index) {
					return
				}
				count++
			}
		}
	}
}

// fetch starts as many fetches as the limits allow. At most half of them
// prefetch, so that urgent requests do not have to wait.
func (s *session) fetch(ctx context.Context) {
	for s.fetching < s.parallel && s.fetching+len(s.offers) < s.window {
		index, found := s.queue.NextWanted(s.wanted.Take)
		ahead := !found
		if ahead {
			if s.ahead >= (s.parallel+1)/2 || s.fetching+len(s.offers) >= (s.window+1)/2 {
				return
			}
			if index, found = s.queue.NextExpected(); !found {
				return
			}
			s.ahead++
		}
		s.fetching++
		s.fetchers.Go(func() {
			chunk, err := callback.Call(s.log, func() (Chunk, error) { return s.memory.Fetch(ctx, index) })
			s.fetched <- fetched{index: index, ahead: ahead, chunk: chunk, err: err}
		})
	}
}

// offer offers a fetched chunk to Kiln.
func (s *session) offer(found fetched) error {
	if found.err != nil {
		found.chunk.done()
		return fmt.Errorf("chunk %d: %w", found.index, found.err)
	}
	part := s.memory.part(found.index, 1)
	switch found.chunk.contents {
	case onlyZeros:
		return s.connection.Send(toKiln{Zeros: &part}, nil)
	case inFile:
		return s.provideFile(part, found.chunk)
	case inBytes:
		if int64(len(found.chunk.data)) < part.Size {
			return fmt.Errorf("chunk %d has %d bytes instead of %d",
				found.index, len(found.chunk.data), part.Size)
		}
		file, err := fileInMemory(found.chunk.data[:part.Size])
		if err != nil {
			return fmt.Errorf("chunk %d: %w", found.index, err)
		}
		// Kiln then has its own descriptor, and the memory is freed when Kiln closes
		// it.
		defer file.Close()
		return s.provide(part, Chunk{}, file, 0)
	default:
		return fmt.Errorf("Memory.Fetch returned neither chunk %d nor an error", found.index)
	}
}

// provideFile offers a chunk in a file of the caller. The VM receives a file that
// it cannot change.
func (s *session) provideFile(part part, chunk Chunk) error {
	writable, err := readonly.IsWritable(chunk.file)
	if err != nil {
		chunk.done()
		return fmt.Errorf("cannot use the file of a chunk: %w", err)
	}
	if !writable {
		return s.provide(part, chunk, chunk.file, chunk.offset)
	}
	file, err := readonly.Reopen(chunk.file)
	if err != nil {
		chunk.done()
		return fmt.Errorf("cannot open the file of a chunk for reading: %w", err)
	}
	defer file.Close()
	if err := readonly.Protect(file); err != nil {
		chunk.done()
		return fmt.Errorf("cannot protect the file of a chunk: %w", err)
	}
	return s.provide(part, chunk, file, chunk.offset)
}

// provide sends an offer, and keeps the chunk until Kiln has taken it.
func (s *session) provide(part part, chunk Chunk, file *os.File, offset int64) error {
	s.lastID++
	s.offers[s.lastID] = chunk
	return s.connection.Send(toKiln{Provide: &provide{ID: s.lastID, part: part, Offset: offset}}, file)
}
