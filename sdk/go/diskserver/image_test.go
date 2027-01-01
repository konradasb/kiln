package diskserver

import (
	"bytes"
	"context"
	"errors"
	"math"
	"os"
	"slices"
	"strings"
	"sync/atomic"
	"testing"
	"testing/synctest"
)

func TestWantedPiecesAreInTheCacheFile(t *testing.T) {
	image := imageOf(t, numbered(8))
	kiln := attach(t, image)
	kiln.want(2, 3)
	if ready := kiln.hearReady(3); !slices.Equal(ready, []int{2, 3, 4}) {
		t.Errorf("got the pieces %v", ready)
	}
	content, err := os.ReadFile(image.cache.Name())
	if err != nil {
		t.Fatal(err)
	}
	expected := slices.Concat(make([]byte, 2*pieceSize), piece(2), piece(3), piece(4), make([]byte, 3*pieceSize))
	if !bytes.Equal(content, expected) {
		t.Error("the cache file has other content")
	}
	// The VM already has the report of these pieces.
	kiln.want(3, 1)
	kiln.HearNothing()
	kiln.Disconnect()
	if err := kiln.End(); err != nil {
		t.Error(err)
	}
}

func TestTheLastPieceMayBeShort(t *testing.T) {
	source := numbered(0)
	source.Size, source.PieceSize = 4*pieceSize+sectorSize, 4*pieceSize
	source.Fetch = func(context.Context, int) ([]byte, error) { return make([]byte, sectorSize), nil }
	kiln := attach(t, imageOf(t, source))
	kiln.Want(4*pieceSize, sectorSize)
	expected := part{Position: 4 * pieceSize, Size: sectorSize}
	if ready := kiln.Hear().Ready; ready == nil || *ready != expected {
		t.Errorf("got %+v, want %+v", ready, expected)
	}
}

func TestVMsShareThePieces(t *testing.T) {
	var fetched atomic.Int32
	source := numbered(6)
	content := make(chan []byte)
	source.Fetch = func(context.Context, int) ([]byte, error) {
		fetched.Add(1)
		return <-content, nil
	}
	source.IsReady = func(index int) bool { return index != 1 && index != 4 }
	image := imageOf(t, source)
	first, second := attach(t, image), attach(t, image)
	for _, kiln := range []*fakeKiln{first, second} {
		for _, expected := range []part{{0, pieceSize}, {2 * pieceSize, 2 * pieceSize}, {5 * pieceSize, pieceSize}} {
			if ready := kiln.Hear().Ready; ready == nil || *ready != expected {
				t.Errorf("got %+v, want %+v", ready, expected)
			}
		}
		kiln.want(0, 3)
	}
	content <- piece(1)
	// Both VMs receive the report, and so does a later one.
	for _, kiln := range []*fakeKiln{first, second} {
		if ready := kiln.hearReady(1); !slices.Equal(ready, []int{1}) {
			t.Errorf("got the pieces %v", ready)
		}
	}
	if ready := attach(t, image).hearReady(5); !slices.Equal(ready, []int{0, 1, 2, 3, 5}) {
		t.Errorf("got the pieces %v", ready)
	}
	if count := fetched.Load(); count != 1 {
		t.Errorf("fetched the piece %d times", count)
	}
}

func TestWantedPiecesPrecedeThoseToPrefetch(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		fetch := make(chan int)
		source := numbered(20)
		source.Ahead, source.ReadAhead, source.Parallel = []int{9, 8, 7}, 2, 2
		source.Fetch = func(_ context.Context, index int) ([]byte, error) {
			fetch <- index
			return piece(index), nil
		}
		var waited []int
		source.Waited = func(index int) { waited = append(waited, index) }
		kiln := attach(t, imageOf(t, source))
		// The prefetch of piece 9 has started.
		synctest.Wait()
		kiln.want(14, 1)
		kiln.want(18, 2)
		kiln.want(7, 1)
		kiln.want(7, 1)
		synctest.Wait()
		first := []int{<-fetch, <-fetch}
		if slices.Sort(first); !slices.Equal(first, []int{9, 14}) {
			t.Errorf("got %v first", first)
		}
		rest := map[int]int{}
		for place := range 6 {
			synctest.Wait()
			rest[<-fetch] = place
		}
		if len(rest) != 6 || max(rest[18], rest[19], rest[7]) > min(rest[8], rest[15], rest[16]) {
			t.Errorf("got the remaining pieces at %v", rest)
		}
		kiln.Disconnect()
		if err := kiln.End(); err != nil {
			t.Error(err)
		}
		if !slices.Equal(waited, []int{14, 18, 19, 7}) {
			t.Errorf("the guest waited for %v", waited)
		}
	})
}

func TestAPieceThatCannotBeFetchedIsRequestedAgain(t *testing.T) {
	var fetched atomic.Int32
	source := numbered(3)
	source.Ahead = []int{0}
	source.Fetch = func(_ context.Context, index int) ([]byte, error) {
		switch {
		case index == 0:
			return nil, errors.New("the store is gone")
		case fetched.Add(1) == 1:
			return []byte{1}, nil
		default:
			return piece(index), nil
		}
	}
	image := imageOf(t, source)
	kiln, other := attach(t, image), attach(t, image)
	kiln.want(1, 1)
	answer := kiln.Hear().Unavailable
	expected := unavailable{part{pieceSize, pieceSize}, "piece 1: the content has 1 bytes instead of 4096"}
	if answer == nil || *answer != expected {
		t.Errorf("got %+v, want %+v", answer, expected)
	}
	// The other VM does not wait for the piece. A failed prefetch is not reported.
	other.HearNothing()
	kiln.want(1, 1)
	if ready := kiln.hearReady(1); !slices.Equal(ready, []int{1}) {
		t.Errorf("got the pieces %v", ready)
	}
}

func TestFetchesEndWithTheLastVM(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		source := numbered(3)
		source.Ahead = []int{2}
		var cancelled atomic.Int32
		var release = make(chan struct{})
		source.Fetch = func(ctx context.Context, index int) ([]byte, error) {
			if cancelled.Load() < 2 {
				<-ctx.Done()
				cancelled.Add(1)
				<-release
				return nil, ctx.Err()
			}
			return piece(index), nil
		}
		image := imageOf(t, source)
		first, second := attach(t, image), attach(t, image)
		first.want(0, 1)
		synctest.Wait()
		first.Disconnect()
		synctest.Wait()
		if count := cancelled.Load(); count != 0 {
			t.Errorf("%d fetches were cancelled although a VM remains", count)
		}
		second.Disconnect()
		synctest.Wait()
		// The next VM arrives while the cancelled fetches have not returned.
		third := attach(t, image)
		third.want(0, 1)
		synctest.Wait()
		close(release)
		if ready := third.hearReady(2); !slices.Equal(ready, []int{0, 2}) {
			t.Errorf("got the pieces %v", ready)
		}
		third.Disconnect()
		for _, kiln := range []*fakeKiln{first, second, third} {
			if err := kiln.End(); err != nil {
				t.Error(err)
			}
		}
	})
}

func TestInvalidImagesAreRefused(t *testing.T) {
	for name, test := range map[string]struct {
		change  func(*Source)
		failure string
	}{
		"half a sector":     {func(s *Source) { s.Size += 256 }, "8448 bytes is not a multiple of 512"},
		"no content":        {func(s *Source) { s.Size = 0 }, "0 bytes is not a multiple"},
		"small pieces":      {func(s *Source) { s.PieceSize = 2048 }, "from 4096 to 16777216"},
		"uneven pieces":     {func(s *Source) { s.PieceSize = 12288 }, "not a power of two"},
		"large pieces":      {func(s *Source) { s.PieceSize = 32 << 20 }, "from 4096 to 16777216"},
		"too many pieces":   {func(s *Source) { s.Size = 1 << 40 }, "more than 67108864 pieces"},
		"no fetch":          {func(s *Source) { s.Fetch = nil }, "Source.Fetch is not set"},
		"no such piece":     {func(s *Source) { s.Ahead = []int{2} }, "contains piece 2, but the disk has 2 pieces"},
		"another file size": {func(s *Source) { s.Size = 4 * pieceSize }, "8192 bytes, but the disk has 16384 bytes"},
	} {
		t.Run(name, func(t *testing.T) {
			source := numbered(2)
			cache := imageOf(t, source).cache
			test.change(&source)
			if _, err := NewImage(cache.File, source); err == nil || !strings.Contains(err.Error(), test.failure) {
				t.Errorf("got %v", err)
			}
		})
	}
}

func TestReadAheadCanCoverTheWholeDisk(t *testing.T) {
	source := numbered(4)
	source.ReadAhead = math.MaxInt
	kiln := attach(t, imageOf(t, source))
	kiln.want(0, 1)
	if ready := kiln.hearReady(4); !slices.Equal(ready, []int{0, 1, 2, 3}) {
		t.Errorf("got the pieces %v", ready)
	}
}
