package messagesocket

import (
	"slices"
	"testing"
	"testing/synctest"
	"time"
)

func TestALoopOfRefusalsWritesOneMessagePerInterval(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		var logged []int
		refusals := refusals{log: func(omitted int) { logged = append(logged, omitted) }}
		expect := func(expected ...int) {
			t.Helper()
			synctest.Wait()
			// The mutex also protects the messages.
			refusals.mu.Lock()
			defer refusals.mu.Unlock()
			if !slices.Equal(logged, expected) {
				t.Errorf("got %v, want %v", logged, expected)
			}
		}
		for range 1001 {
			refusals.add()
		}
		expect(0)
		time.Sleep(refusalInterval)
		expect(0, 1000)
		refusals.add()
		expect(0, 1000)
		time.Sleep(refusalInterval)
		expect(0, 1000, 1)

		// Without a refusal in an interval, the next one is logged at once.
		time.Sleep(refusalInterval)
		expect(0, 1000, 1)
		refusals.add()
		expect(0, 1000, 1, 0)

		// The end of the server does not wait for the interval.
		refusals.add()
		refusals.close()
		expect(0, 1000, 1, 0, 1)
		time.Sleep(refusalInterval)
		expect(0, 1000, 1, 0, 1)
	})
}
