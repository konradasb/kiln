package diskserver

import (
	"context"
	"errors"
	"fmt"
	"log/slog"
	"os"
	"slices"
	"sync"

	"github.com/konradasb/kiln/sdk/go/internal/callback"
	"github.com/konradasb/kiln/sdk/go/internal/fetchqueue"
	"github.com/konradasb/kiln/sdk/go/internal/messagesocket"
	"github.com/konradasb/kiln/sdk/go/internal/readonly"
)

const (
	// defaultParallel is the default number of concurrent fetches.
	defaultParallel = 16
	// sectorSize is the unit of the disk size.
	sectorSize = 512
	// minPieceSize and maxPieceSize are the limits of a piece.
	minPieceSize = 4 << 10
	maxPieceSize = 16 << 20
	// maxPieces is the maximum number of pieces of a disk.
	maxPieces = 64 << 20
	// piecesAtOnce is the maximum number of pieces that are requested while the
	// lock is held, so that a VM with a large request does not delay the others.
	piecesAtOnce = 4096
)

// Source describes the content of an image, and how to fetch it. The image
// consists of pieces of equal size.
type Source struct {
	// Size is the size of the disk in bytes, a multiple of 512.
	Size int64
	// PieceSize is the size of each piece except the last, which can be shorter.
	// It must be a power of two from 4 KiB to 16 MiB. A guest waits for whole
	// pieces.
	PieceSize int64
	// Fetch returns the content of the piece with this index, starting with 0. It
	// is called from several goroutines concurrently, but never concurrently for
	// the same piece. Its context ends when no VM uses the image anymore.
	Fetch func(ctx context.Context, index int) ([]byte, error)
	// Parallel is the maximum number of concurrent fetches. Zero means 16. At most
	// half of them are used to prefetch.
	Parallel int
	// IsReady returns whether the cache file already contains a piece. This
	// includes pieces of zeros, for which the file can have a hole. IsReady is
	// called once for each piece, and can be nil.
	//
	// A guest reads a wrong answer as zeros or as old data. Fetch returns before the
	// piece is written, so its calls do not prove that the file contains the piece.
	// After a crash of the host, the file can also lack pieces that were written.
	// Compare the content with a checksum, for example.
	IsReady func(index int) bool
	// Ahead contains the pieces to prefetch, in descending order of priority. They
	// are fetched while a VM uses the image. Ahead can be empty.
	Ahead []int
	// ReadAhead is the number of pieces to prefetch after each range that a guest
	// waits for.
	ReadAhead int
	// Waited is called when a guest waits for a piece, at most once for each piece
	// and never concurrently. It must return immediately, and can be nil. It is
	// not called for pieces that were prefetched in time. The best Ahead for this
	// image on another host consists of this Ahead followed by the pieces passed
	// to Waited.
	Waited func(index int)
}

// check verifies the fields.
func (s *Source) check() error {
	switch {
	case s.Size <= 0 || s.Size%sectorSize != 0:
		return fmt.Errorf("the disk size of %d bytes is not a multiple of %d", s.Size, sectorSize)
	case s.PieceSize < minPieceSize || s.PieceSize > maxPieceSize || s.PieceSize&(s.PieceSize-1) != 0:
		return fmt.Errorf("the piece size of %d bytes is not a power of two from %d to %d",
			s.PieceSize, minPieceSize, maxPieceSize)
	case (s.Size-1)/s.PieceSize >= maxPieces:
		return fmt.Errorf("the disk has more than %d pieces", maxPieces)
	case s.Fetch == nil:
		return errors.New("Source.Fetch is not set")
	}
	for _, index := range s.Ahead {
		if index < 0 || index >= s.pieces() {
			return fmt.Errorf("Source.Ahead contains piece %d, but the disk has %d pieces", index, s.pieces())
		}
	}
	return nil
}

// pieces returns the number of pieces.
func (s *Source) pieces() int {
	return int((s.Size-1)/s.PieceSize) + 1
}

// part returns the range of consecutive pieces. The last piece can be shorter.
func (s *Source) part(first, count int) part {
	position := int64(first) * s.PieceSize
	return part{Position: position, Size: min(int64(count)*s.PieceSize, s.Size-position)}
}

// Image is a disk image whose pieces are fetched into a cache file when a guest
// first reads them. Several VMs can use an image concurrently.
type Image struct {
	source Source
	cache  *cacheFile

	// mu protects the fields below, and the state of the clients.
	mu sync.Mutex
	// clients contains the VMs that use the image. A VM moves to the end when the
	// fetch of a piece starts for it.
	clients []*client
	// log receives the panics of Fetch. It is the log of the server with the newest
	// client.
	log *slog.Logger
	// queue contains the pieces to prefetch.
	queue *fetchqueue.Queue
	// ready contains whether the cache file has a piece, and waited whether a
	// guest has waited for it.
	ready, waited []bool
	// fetching is the number of current fetches. ahead is the number of those that
	// prefetch.
	fetching, ahead int
	// used ends when the last client has left. stop ends it.
	used context.Context
	stop context.CancelFunc
}

// NewImage returns an image with this cache file, which must be open for reading
// and writing. An empty file is extended to the size of the disk, without the
// use of disk space. The file must stay open while a VM uses the image. No other
// Image can use it at the same time.
//
// The VMs can only read the file. NewImage therefore removes the write
// permissions of the group and of other users, if there are any. On Linux, it
// requires /proc.
func NewImage(cache *os.File, source Source) (*Image, error) {
	if err := source.check(); err != nil {
		return nil, err
	}
	status, err := cache.Stat()
	if err != nil {
		return nil, err
	}
	switch status.Size() {
	case source.Size:
	case 0:
		if err := cache.Truncate(source.Size); err != nil {
			return nil, err
		}
	default:
		return nil, fmt.Errorf("the cache file has a size of %d bytes, but the disk has %d bytes",
			status.Size(), source.Size)
	}
	if err := readonly.Protect(cache); err != nil {
		return nil, fmt.Errorf("cannot protect the cache file: %w", err)
	}
	// This fails here rather than for each VM.
	file, err := readonly.Reopen(cache)
	if err != nil {
		return nil, fmt.Errorf("cannot open the cache file for reading: %w", err)
	}
	file.Close()
	lasting := &cacheFile{File: cache}
	if err := lasting.check(); err != nil {
		return nil, err
	}
	if source.Parallel <= 0 {
		source.Parallel = defaultParallel
	}
	pieces := source.pieces()
	image := &Image{
		source: source, cache: lasting,
		queue: fetchqueue.New(pieces),
		ready: make([]bool, pieces), waited: make([]bool, pieces),
	}
	for index := range image.ready {
		if source.IsReady != nil && source.IsReady(index) {
			image.ready[index] = true
			image.queue.Skip(index)
		}
	}
	for _, index := range source.Ahead {
		image.queue.Expect(index)
	}
	return image, nil
}

// attach adds a client of a server with this log, and reports the ready pieces
// to it.
func (i *Image) attach(log *slog.Logger) *client {
	client := newClient(len(i.ready))
	i.mu.Lock()
	defer i.mu.Unlock()
	if len(i.clients) == 0 {
		i.used, i.stop = context.WithCancel(context.Background())
	}
	i.clients = append(i.clients, client)
	i.log = log
	for index, ready := range i.ready {
		if ready {
			client.tell(news{first: index, count: 1})
		}
	}
	i.fetch()
	return client
}

// detach removes a client. Without clients, all fetches are cancelled.
func (i *Image) detach(leaving *client) {
	i.mu.Lock()
	defer i.mu.Unlock()
	i.clients = slices.DeleteFunc(i.clients, func(other *client) bool { return other == leaving })
	if len(i.clients) == 0 {
		i.stop()
	}
}

// want requests the missing pieces of a range that a guest waits for.
func (i *Image) want(client *client, part part) error {
	end := part.Position + part.Size
	aligned := part.Position%i.source.PieceSize == 0 && (part.Size%i.source.PieceSize == 0 || end == i.source.Size)
	if part.Position < 0 || part.Size <= 0 || part.Size > i.source.Size-part.Position || !aligned {
		return fmt.Errorf("the range of %d bytes at %d is invalid", part.Size, part.Position)
	}
	next := int((end-1)/i.source.PieceSize) + 1
	for first := int(part.Position / i.source.PieceSize); first < next; first += piecesAtOnce {
		i.wantPieces(client, first, min(first+piecesAtOnce, next))
	}
	i.expect(next)
	return nil
}

// wantPieces requests the missing pieces from first up to, but not including,
// next.
func (i *Image) wantPieces(client *client, first, next int) {
	i.mu.Lock()
	defer i.mu.Unlock()
	for index := first; index < next; index++ {
		// The client has a report of each ready piece, or will receive it.
		if i.ready[index] {
			continue
		}
		client.want(index)
		if !i.waited[index] {
			i.waited[index] = true
			if i.source.Waited != nil {
				i.source.Waited(index)
			}
		}
	}
	i.fetch()
}

// expect prefetches the pieces after a range that a guest waits for.
func (i *Image) expect(next int) {
	i.mu.Lock()
	defer i.mu.Unlock()
	for index := next; index < next+min(i.source.ReadAhead, len(i.ready)-next); index++ {
		i.queue.Expect(index)
	}
	i.fetch()
}

// newsFor removes the reports for a client.
func (i *Image) newsFor(client *client) []news {
	i.mu.Lock()
	defer i.mu.Unlock()
	reports := client.news
	client.news = nil
	return reports
}

// message returns the message with a report.
func (i *Image) message(report news) toKiln {
	part := i.source.part(report.first, report.count)
	if report.failure != "" {
		return toKiln{Unavailable: &unavailable{part: part, Message: report.failure}}
	}
	return toKiln{Ready: &part}
}

// nextWanted starts the next piece that a guest waits for. The VMs take turns,
// so that a VM with many requests does not delay the others.
func (i *Image) nextWanted() (int, bool) {
	for place, client := range i.clients {
		if index, found := i.queue.NextWanted(client.nextWanted); found {
			i.clients = append(slices.Delete(i.clients, place, place+1), client)
			return index, true
		}
	}
	return 0, false
}

// fetch starts as many fetches as the limit allows. At most half of them
// prefetch, so that urgent requests do not have to wait. The caller holds the
// lock.
func (i *Image) fetch() {
	for len(i.clients) > 0 && i.fetching < i.source.Parallel {
		index, found := i.nextWanted()
		ahead := !found
		if ahead {
			if i.ahead >= (i.source.Parallel+1)/2 {
				return
			}
			if index, found = i.queue.NextExpected(); !found {
				return
			}
			i.ahead++
		}
		i.fetching++
		used, log := i.used, i.log
		go func() {
			err := i.store(used, log, index)
			i.finish(used, index, ahead, err)
		}()
	}
}

// store writes a piece to the cache file.
func (i *Image) store(ctx context.Context, log *slog.Logger, index int) error {
	content, err := callback.Call(log, func() ([]byte, error) { return i.source.Fetch(ctx, index) })
	if err == nil {
		err = ctx.Err()
	}
	if err != nil {
		return err
	}
	part := i.source.part(index, 1)
	if int64(len(content)) != part.Size {
		return fmt.Errorf("the content has %d bytes instead of %d", len(content), part.Size)
	}
	return i.cache.write(content, part.Position)
}

// finish reports the result of a fetch to the clients, and starts further
// fetches.
func (i *Image) finish(used context.Context, index int, ahead bool, err error) {
	i.mu.Lock()
	defer i.mu.Unlock()
	i.fetching--
	if ahead {
		i.ahead--
	}
	report := news{first: index, count: 1}
	if err == nil {
		i.ready[index] = true
	} else {
		i.queue.Reset(index)
		report.failure = messagesocket.Shorten(fmt.Errorf("piece %d: %w", index, err))
		if ahead && used.Err() != nil {
			// The next VM can still benefit from the piece.
			i.queue.Expect(index)
		}
	}
	for _, client := range i.clients {
		if err != nil {
			// The reason can be the loss of the cache file, which ends all connections.
			client.interrupt()
		}
		waiting := client.waiting[index]
		switch {
		case err != nil && waiting && used.Err() != nil:
			// This client arrived after the fetch had been cancelled.
			client.want(index)
			continue
		case err == nil || waiting:
			client.tell(report)
		}
		client.waiting[index] = false
	}
	i.fetch()
}
