// Package fetchqueue orders the fetches of a server. Chunks that a guest waits
// for precede those to prefetch.
package fetchqueue

import "slices"

// progress is the state of a chunk.
type progress uint8

const (
	// idle: the chunk was not requested.
	idle progress = iota
	// expected: a guest will probably access the chunk.
	expected
	// wanted: a guest waits for the chunk.
	wanted
	// started: the chunk is being fetched, or does not need to be fetched.
	started
)

// Queue contains the chunks to fetch, each at most once.
type Queue struct {
	progress []progress
	wanted   []int
	expected []int
}

// New returns an empty queue for a number of chunks.
func New(chunks int) *Queue {
	return &Queue{progress: make([]progress, chunks)}
}

// Want appends a chunk that a guest waits for.
func (q *Queue) Want(index int) {
	if q.progress[index] < wanted {
		q.progress[index] = wanted
		q.wanted = append(q.wanted, index)
	}
}

// Expect appends a chunk to prefetch.
func (q *Queue) Expect(index int) {
	if q.progress[index] < expected {
		q.progress[index] = expected
		q.expected = append(q.expected, index)
	}
}

// Prefer gives chunks to prefetch priority over earlier ones.
func (q *Queue) Prefer(chunks []int) {
	before := q.expected
	q.expected = nil
	for _, index := range before {
		if q.progress[index] == expected {
			q.progress[index] = idle
		}
	}
	for _, index := range slices.Concat(chunks, before) {
		q.Expect(index)
	}
}

// Skip marks a chunk that does not need to be fetched.
func (q *Queue) Skip(index int) {
	q.progress[index] = started
}

// Reset marks a chunk whose fetch has failed, so that it can be requested again.
func (q *Queue) Reset(index int) {
	q.progress[index] = idle
}

// NextWanted removes the next chunk that a guest waits for.
func (q *Queue) NextWanted() (int, bool) {
	return q.next(&q.wanted, wanted)
}

// NextExpected removes the next chunk to prefetch.
func (q *Queue) NextExpected() (int, bool) {
	return q.next(&q.expected, expected)
}

// next removes the next chunk of a list that is still in the given state.
func (q *Queue) next(list *[]int, still progress) (int, bool) {
	for len(*list) > 0 {
		index := (*list)[0]
		*list = (*list)[1:]
		if q.progress[index] == still {
			q.progress[index] = started
			return index, true
		}
	}
	return 0, false
}
