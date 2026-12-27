package memoryserver

import (
	"context"
	"errors"
	"fmt"
	"io"
	"os"
	"slices"
	"sync"

	"github.com/konradasb/kiln/sdk/go/internal/fetchqueue"
	"github.com/konradasb/kiln/sdk/go/internal/messagesocket"
)

// session provides one VM with its memory. A single goroutine owns its state.
// Other goroutines wait for packets and chunks, and send them to it.
type session struct {
	connection messagesocket.Connection
	memory     *Memory
	queue      *fetchqueue.Queue
	// waited contains the chunks that the guest has waited for.
	waited map[int]bool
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
	ctx, cancel := context.WithCancelCause(ctx)
	received := make(chan []byte)
	var receiver sync.WaitGroup
	receiver.Go(func() {
		for {
			packet, err := connection.Receive()
			if err != nil {
				cancel(err)
				return
			}
			select {
			case received <- packet:
			case <-ctx.Done():
				return
			}
		}
	})
	err := converse(ctx, connection, server, received)
	// Errors that result from the end of the connection, such as a cancelled
	// fetch, are not reported.
	if cause := context.Cause(ctx); cause != nil {
		err = cause
	}
	if errors.Is(err, io.EOF) {
		err = nil
	}
	if err != nil {
		// If this fails, the end of the connection indicates the failure.
		_ = connection.Send(toKiln{Failed: messagesocket.Failure(err)}, nil)
	}
	cancel(err)
	err = errors.Join(err, connection.Close())
	receiver.Wait()
	return err
}

// converse exchanges messages with a VM. It returns nil after the VM has
// received all of its memory.
func converse(ctx context.Context, connection messagesocket.Connection, server *Server, received <-chan []byte) error {
	message, err := next(ctx, received)
	if err != nil {
		return err
	}
	hello := message.Hello
	switch {
	case hello == nil:
		return errors.New("the first message is not `hello`")
	case !slices.Contains(hello.Versions, version):
		return fmt.Errorf("the protocol versions %v are not supported, only %d", hello.Versions, version)
	case hello.MemoryBytes <= 0 || hello.MemoryBytes%pageSize != 0:
		return fmt.Errorf("invalid memory size of %d bytes", hello.MemoryBytes)
	case hello.Window <= 0:
		return fmt.Errorf("invalid window of %d offers", hello.Window)
	}
	vm := VM{Snapshot: hello.Snapshot, MemoryBytes: hello.MemoryBytes}
	memory, err := server.Open(ctx, vm)
	if err != nil {
		return err
	}
	if err := memory.check(vm); err != nil {
		return err
	}
	if err := connection.Send(toKiln{Welcome: &welcome{Version: version}}, nil); err != nil {
		return err
	}
	parallel := server.parallel()
	s := session{
		connection: connection,
		memory:     memory,
		queue:      fetchqueue.New(memory.chunks()),
		waited:     make(map[int]bool),
		parallel:   parallel,
		window:     hello.Window,
		fetched:    make(chan fetched, parallel),
		offers:     make(map[uint64]Chunk),
	}
	return s.run(ctx, received)
}

// next waits for a message.
func next(ctx context.Context, received <-chan []byte) (fromKiln, error) {
	select {
	case packet := <-received:
		return messagesocket.Parse[fromKiln](packet)
	case <-ctx.Done():
		return fromKiln{}, context.Cause(ctx)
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
				return err
			}
			if message.Complete != nil {
				return nil
			}
			if err := s.answer(message); err != nil {
				return err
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
		return s.each(*message.Want, s.want)
	case message.Soon != nil:
		return s.expect(message.Soon.Ranges)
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
	if s.memory.Waited != nil && !s.waited[index] {
		s.waited[index] = true
		s.memory.Waited(index)
	}
	s.queue.Want(index)
}

// expect gives the chunks in these ranges priority over earlier ones to
// prefetch.
func (s *session) expect(ranges []part) error {
	var chunks []int
	for _, part := range ranges {
		if err := s.each(part, func(index int) { chunks = append(chunks, index) }); err != nil {
			return err
		}
	}
	s.queue.Prefer(chunks)
	return nil
}

// each calls a function for every chunk that overlaps a range.
func (s *session) each(part part, do func(index int)) error {
	if err := part.check(s.memory.Size); err != nil {
		return err
	}
	last := (part.Position + part.Size - 1) / s.memory.ChunkSize
	for index := part.Position / s.memory.ChunkSize; index <= last; index++ {
		do(int(index))
	}
	return nil
}

// fetch starts as many fetches as the limits allow. At most half of them
// prefetch, so that urgent requests do not have to wait.
func (s *session) fetch(ctx context.Context) {
	for s.fetching < s.parallel && s.fetching+len(s.offers) < s.window {
		index, found := s.queue.NextWanted()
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
			chunk, err := s.memory.Fetch(ctx, index)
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
		return s.provide(part, found.chunk, found.chunk.file, found.chunk.offset)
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

// provide sends an offer, and keeps the chunk until Kiln has taken it.
func (s *session) provide(part part, chunk Chunk, file *os.File, offset int64) error {
	s.lastID++
	s.offers[s.lastID] = chunk
	return s.connection.Send(toKiln{Provide: &provide{ID: s.lastID, part: part, Offset: offset}}, file)
}
