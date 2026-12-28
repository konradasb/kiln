package fetchqueue

import "iter"

// Runs is a list of chunks. Consecutive chunks use the memory of a single one,
// so a short message of a VM cannot cause a long list.
type Runs []run

// run contains the chunks from first up to, but not including, end.
type run struct{ first, end int }

// Add appends a chunk.
func (r *Runs) Add(index int) {
	if last := len(*r) - 1; last >= 0 && (*r)[last].end == index {
		(*r)[last].end++
		return
	}
	*r = append(*r, run{first: index, end: index + 1})
}

// Take removes the first chunk. The result is false if the list is empty.
func (r *Runs) Take() (int, bool) {
	if len(*r) == 0 {
		return 0, false
	}
	first := &(*r)[0]
	index := first.first
	first.first++
	if first.first == first.end {
		*r = (*r)[1:]
	}
	return index, true
}

// all returns the chunks in order.
func (r Runs) all() iter.Seq[int] {
	return func(yield func(int) bool) {
		for _, run := range r {
			for index := run.first; index < run.end; index++ {
				if !yield(index) {
					return
				}
			}
		}
	}
}

// UniqueRuns is a list that contains each chunk at most once, so its size is
// limited.
type UniqueRuns struct {
	runs Runs
	// contains is true for each chunk in the list.
	contains []bool
}

// NewUniqueRuns returns an empty list for a number of chunks.
func NewUniqueRuns(chunks int) UniqueRuns {
	return UniqueRuns{contains: make([]bool, chunks)}
}

// Add appends a chunk, unless the list contains it.
func (u *UniqueRuns) Add(index int) {
	if !u.contains[index] {
		u.contains[index] = true
		u.runs.Add(index)
	}
}

// Take removes the first chunk. The result is false if the list is empty.
func (u *UniqueRuns) Take() (int, bool) {
	index, found := u.runs.Take()
	if found {
		u.contains[index] = false
	}
	return index, found
}

// takeAll removes all chunks, and returns them.
func (u *UniqueRuns) takeAll() Runs {
	runs := u.runs
	u.runs = nil
	for index := range runs.all() {
		u.contains[index] = false
	}
	return runs
}
