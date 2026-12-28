package messagesocket

import "testing"

func TestAProcessHasItsOwnLimit(t *testing.T) {
	processes := processes{limit: 2}
	for _, step := range []struct {
		process int32
		enters  bool
	}{{7, true}, {7, true}, {7, false}, {8, true}, {invisible, true}, {invisible, true}, {invisible, true}} {
		if enters := processes.enter(step.process); enters != step.enters {
			t.Errorf("process %d: got %t", step.process, enters)
		}
	}
	processes.leave(7)
	if !processes.enter(7) || processes.enter(7) {
		t.Error("the end of a connection does not permit exactly one other")
	}
	for _, process := range []int32{7, 7, 8, invisible} {
		processes.leave(process)
	}
	if len(processes.counts) != 0 {
		t.Errorf("the counts %v remain", processes.counts)
	}
}
