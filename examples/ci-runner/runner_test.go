package main

import (
	"context"
	"errors"
	"fmt"
	"sync/atomic"
	"testing"
	"time"
)

func TestTheNumberOfParallelJobsIsLimited(t *testing.T) {
	const parallel = 3
	var jobs []job
	for number := range 20 {
		jobs = append(jobs, job{Name: fmt.Sprint(number)})
	}
	var running, most atomic.Int32
	results := runAll(t.Context(), jobs, parallel, func(_ context.Context, job job) result {
		now := running.Add(1)
		for seen := most.Load(); now > seen && !most.CompareAndSwap(seen, now); seen = most.Load() {
		}
		time.Sleep(time.Millisecond)
		running.Add(-1)
		return result{Name: job.Name}
	})
	if most.Load() != parallel {
		t.Errorf("%d jobs ran at the same time", most.Load())
	}
	for index, result := range results {
		if result.Name != jobs[index].Name {
			t.Errorf("the result %d is that of %s", index, result.Name)
		}
	}
}

func TestACancelledJobCreatesNothing(t *testing.T) {
	cause := errors.New("interrupted")
	ctx, cancel := context.WithCancelCause(t.Context())
	cancel(cause)
	// A fork would dereference the parent, which is nil.
	ended := runner{results: t.TempDir()}.run(ctx, job{Name: "a"})
	if ended.Passed || ended.Error != cause.Error() {
		t.Errorf("the result is %v", ended)
	}
}

func TestGuestsCannotControlTheTerminal(t *testing.T) {
	line := result{Name: "a", Error: "\x1b[2Jgone\n\u009b1mbold"}.String()
	if want := "failed a (0.0 s):  [2Jgone  1mbold"; line != want {
		t.Errorf("the line is %q, and not %q", line, want)
	}
}
