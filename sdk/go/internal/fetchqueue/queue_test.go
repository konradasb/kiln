package fetchqueue

import (
	"slices"
	"testing"
)

// drain removes all chunks with this function.
func drain(next func() (int, bool)) []int {
	var chunks []int
	for index, found := next(); found; index, found = next() {
		chunks = append(chunks, index)
	}
	return chunks
}

func TestWantedChunksPrecedeExpectedOnes(t *testing.T) {
	queue := New(8)
	for _, index := range []int{5, 6, 7} {
		queue.Expect(index)
	}
	for _, index := range []int{2, 6, 2} {
		queue.Want(index)
	}
	queue.Prefer(slices.Values([]int{1, 7, 2}))
	queue.Skip(5)
	if chunks := drain(queue.NextWanted); !slices.Equal(chunks, []int{2, 6}) {
		t.Errorf("got the wanted chunks %v", chunks)
	}
	if chunks := drain(queue.NextExpected); !slices.Equal(chunks, []int{1, 7}) {
		t.Errorf("got the expected chunks %v", chunks)
	}
	queue.Want(1)
	if chunks := drain(queue.NextWanted); chunks != nil {
		t.Errorf("got the chunks %v again", chunks)
	}
	queue.Reset(1)
	queue.Want(1)
	if chunks := drain(queue.NextWanted); !slices.Equal(chunks, []int{1}) {
		t.Errorf("got the chunks %v after a failure", chunks)
	}
}

func TestConsecutiveChunksNeedNoMemory(t *testing.T) {
	const chunks = 1 << 20
	queue := New(chunks)
	all := func(yield func(int) bool) {
		for index := 0; index < chunks && yield(index); index++ {
		}
	}
	queue.Prefer(all)
	queue.Prefer(all)
	for index := range chunks {
		queue.Want(index)
	}
	if len(queue.expected) != 1 || len(queue.wanted) != 1 {
		t.Errorf("the queue has %d and %d runs", len(queue.expected), len(queue.wanted))
	}
}
