// Package fetchqueue orders the fetches of a server. Chunks that a guest waits
// for precede those to prefetch. Each VM has its own list of these wanted
// chunks, so that the VMs of an image can take turns.
package fetchqueue

import "iter"

// Queue contains the chunks to prefetch, and the record of the started fetches.
type Queue struct {
	// started is true for each chunk that is being fetched, or does not need to be
	// fetched.
	started []bool
	// expected contains the chunks to prefetch. Started chunks are obsolete here.
	expected UniqueRuns
}

// New returns an empty queue for a number of chunks.
func New(chunks int) *Queue {
	return &Queue{started: make([]bool, chunks), expected: NewUniqueRuns(chunks)}
}

// Expect appends a chunk to prefetch.
func (q *Queue) Expect(index int) {
	if !q.started[index] {
		q.expected.Add(index)
	}
}

// Prefer gives chunks to prefetch priority over earlier ones.
func (q *Queue) Prefer(chunks iter.Seq[int]) {
	earlier := q.expected.takeAll()
	for index := range chunks {
		q.Expect(index)
	}
	for index := range earlier.all() {
		q.Expect(index)
	}
}

// Skip marks a chunk that does not need to be fetched.
func (q *Queue) Skip(index int) {
	q.started[index] = true
}

// Reset marks a chunk whose fetch has failed, so that it can be requested again.
func (q *Queue) Reset(index int) {
	q.started[index] = false
}

// NextWanted starts the first chunk to fetch from a list of chunks that a guest
// waits for. Take removes the first chunk of the list.
func (q *Queue) NextWanted(take func() (int, bool)) (int, bool) {
	for {
		index, found := take()
		if !found {
			return 0, false
		}
		if !q.started[index] {
			q.started[index] = true
			return index, true
		}
	}
}

// NextExpected starts the next chunk to prefetch.
func (q *Queue) NextExpected() (int, bool) {
	return q.NextWanted(q.expected.Take)
}
