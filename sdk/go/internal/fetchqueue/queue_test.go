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

func TestEachChunkStartsOnce(t *testing.T) {
	queue := New(8)
	for _, index := range []int{5, 6, 7} {
		queue.Expect(index)
	}
	var wanted Runs
	for _, index := range []int{2, 6, 2} {
		wanted.Add(index)
	}
	queue.Prefer(slices.Values([]int{1, 7, 2}))
	queue.Skip(5)
	nextWanted := func() (int, bool) { return queue.NextWanted(wanted.Take) }
	if chunks := drain(nextWanted); !slices.Equal(chunks, []int{2, 6}) {
		t.Errorf("got the wanted chunks %v", chunks)
	}
	if chunks := drain(queue.NextExpected); !slices.Equal(chunks, []int{1, 7}) {
		t.Errorf("got the expected chunks %v", chunks)
	}
	wanted.Add(1)
	if chunks := drain(nextWanted); chunks != nil {
		t.Errorf("got the chunks %v again", chunks)
	}
	queue.Reset(1)
	wanted.Add(1)
	if chunks := drain(nextWanted); !slices.Equal(chunks, []int{1}) {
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
	if count := len(queue.expected.runs); count != 1 {
		t.Errorf("the queue has %d runs", count)
	}
}

func TestAUniqueListContainsAChunkOnce(t *testing.T) {
	list := NewUniqueRuns(4)
	for _, index := range []int{2, 3, 2, 0} {
		list.Add(index)
	}
	if index, _ := list.Take(); index != 2 {
		t.Errorf("got chunk %d", index)
	}
	list.Add(2)
	list.Add(3)
	if chunks := drain(list.Take); !slices.Equal(chunks, []int{3, 0, 2}) {
		t.Errorf("got the chunks %v", chunks)
	}
}
