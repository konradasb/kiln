package messagesocket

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
		log := limitedLog{write: func(failure string, omitted int) {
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
			log.add(fmt.Sprintf("number %d", number))
		}
		expect("number 0, 0 omitted")
		time.Sleep(logInterval)
		expect("number 1000, 1000 omitted")
		log.add("later")
		expect()
		time.Sleep(logInterval)
		expect("later, 1 omitted")

		// Without an error in an interval, the next one is logged at once.
		time.Sleep(logInterval)
		expect()
		log.add("next")
		expect("next, 0 omitted")

		// The end of the server does not wait for the interval.
		log.add("last")
		log.close()
		expect("last, 1 omitted")
		time.Sleep(logInterval)
		expect()
	})
}
