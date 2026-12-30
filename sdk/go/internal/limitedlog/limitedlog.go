// Package limitedlog limits the rate of the log messages of a server. A VM
// process can cause the same failure in a loop, for example with connections
// that begin with an invalid message, and could otherwise fill the log.
package limitedlog

import (
	"sync"
	"time"
)

// Interval is the minimum time between two log messages about the same kind of
// failure.
const Interval = time.Minute

// Log limits the rate of log messages about one kind of failure.
//
// The first failure is logged at once. Of those that follow, only the last one
// is logged, with their number, once in each interval.
type Log[Failure any] struct {
	// Write writes a message. Its second argument is the number of failures that
	// were omitted since the last message, including this one. It is zero for a
	// failure that is logged at once.
	Write func(failure Failure, omitted int)
	// Idle is called after an interval without a failure, if it is not nil. The log
	// then has no state that a new one would lack. Idle must not call its methods.
	Idle func()
	mu   sync.Mutex
	// timer ends the current interval. It is nil if there was no message in the
	// last one.
	timer *time.Timer
	// last is the last omitted failure.
	last    Failure
	omitted int
}

// Add logs or counts a failure.
func (l *Log[Failure]) Add(failure Failure) {
	l.mu.Lock()
	defer l.mu.Unlock()
	if l.timer != nil {
		l.last = failure
		l.omitted++
		return
	}
	l.Write(failure, 0)
	l.timer = time.AfterFunc(Interval, l.endInterval)
}

// endInterval logs the omitted failures. This message starts another interval.
func (l *Log[Failure]) endInterval() {
	l.mu.Lock()
	defer l.mu.Unlock()
	if l.timer == nil {
		return
	}
	if l.omitted == 0 {
		l.timer = nil
		if l.Idle != nil {
			l.Idle()
		}
		return
	}
	l.writeOmitted()
	l.timer.Reset(Interval)
}

// Close logs the omitted failures without waiting for the interval. No message
// follows.
func (l *Log[Failure]) Close() {
	l.mu.Lock()
	defer l.mu.Unlock()
	if l.timer != nil {
		l.timer.Stop()
		l.timer = nil
	}
	if l.omitted > 0 {
		l.writeOmitted()
	}
}

// writeOmitted logs the omitted failures. The caller must hold the mutex.
func (l *Log[Failure]) writeOmitted() {
	l.Write(l.last, l.omitted)
	var none Failure
	l.last, l.omitted = none, 0
}
