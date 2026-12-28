package fetchqueue

import "iter"

// runs is a list of chunks. Consecutive chunks use the memory of a single one,
// so a short message of a VM cannot cause a long list.
type runs []run

// run contains the chunks from first up to, but not including, end.
type run struct{ first, end int }

// add appends a chunk.
func (r *runs) add(index int) {
	if last := len(*r) - 1; last >= 0 && (*r)[last].end == index {
		(*r)[last].end++
		return
	}
	*r = append(*r, run{first: index, end: index + 1})
}

// take removes the first chunk of a list that is not empty.
func (r *runs) take() int {
	first := &(*r)[0]
	index := first.first
	first.first++
	if first.first == first.end {
		*r = (*r)[1:]
	}
	return index
}

// all returns the chunks in order.
func (r runs) all() iter.Seq[int] {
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
