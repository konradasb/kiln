package messagesocket

import (
	"sync"
	"time"
)

// logInterval is the minimum time between two log messages about the same kind
// of failure.
const logInterval = time.Minute

// limitedLog limits the rate of log messages about one kind of failure. A VM
// process can cause the same failure in a loop, for example with connections
// that begin with an invalid message, and could otherwise fill the log of the
// server.
//
// The first error is logged at once. Of those that follow, only the last one is
// logged, with their number, once in each interval.
type limitedLog struct {
	// write writes a message. Its second argument is the number of errors that
	// were omitted since the last message, including this one. It is zero for an
	// error that is logged at once.
	write func(failure string, omitted int)
	mu    sync.Mutex
	// timer ends the current interval. It is nil if there was no message in the
	// last one.
	timer *time.Timer
	// last is the last omitted error.
	last    string
	omitted int
}

// add logs or counts an error.
func (l *limitedLog) add(failure string) {
	l.mu.Lock()
	defer l.mu.Unlock()
	if l.timer != nil {
		l.last = failure
		l.omitted++
		return
	}
	l.write(failure, 0)
	l.timer = time.AfterFunc(logInterval, l.endInterval)
}

// endInterval logs the omitted errors. This message starts another interval.
func (l *limitedLog) endInterval() {
	l.mu.Lock()
	defer l.mu.Unlock()
	if l.timer == nil {
		return
	}
	if l.omitted == 0 {
		l.timer = nil
		return
	}
	l.writeOmitted()
	l.timer.Reset(logInterval)
}

// close logs the omitted errors without waiting for the interval. No message
// follows.
func (l *limitedLog) close() {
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

// writeOmitted logs the omitted errors. The caller must hold the mutex.
func (l *limitedLog) writeOmitted() {
	l.write(l.last, l.omitted)
	l.last, l.omitted = "", 0
}
