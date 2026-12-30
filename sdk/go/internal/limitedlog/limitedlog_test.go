package limitedlog

import (
	"fmt"
	"slices"
	"testing"
	"testing/synctest"
	"time"
)

func TestALoopOfFailuresWritesOneMessagePerInterval(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		var written []string
		log := Log[string]{Write: func(failure string, omitted int) {
			written = append(written, fmt.Sprintf("%s, %d omitted", failure, omitted))
		}}
		expect := func(expected ...string) {
			t.Helper()
			synctest.Wait()
			// The mutex also protects the messages.
			log.mu.Lock()
			defer log.mu.Unlock()
			if !slices.Equal(written, expected) {
				t.Errorf("got %q, want %q", written, expected)
			}
			written = nil
		}
		for number := range 1001 {
			log.Add(fmt.Sprintf("number %d", number))
		}
		expect("number 0, 0 omitted")
		time.Sleep(Interval)
		expect("number 1000, 1000 omitted")
		log.Add("later")
		expect()
		time.Sleep(Interval)
		expect("later, 1 omitted")

		// Without an error in an interval, the next one is logged at once.
		time.Sleep(Interval)
		expect()
		log.Add("next")
		expect("next, 0 omitted")

		// The end of the server does not wait for the interval.
		log.Add("last")
		log.Close()
		expect("last, 1 omitted")
		time.Sleep(Interval)
		expect()
	})
}
