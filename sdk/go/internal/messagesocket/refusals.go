package messagesocket

import (
	"sync"
	"time"
)

// refusalInterval is the minimum time between two log messages about refused
// connections.
const refusalInterval = time.Minute

// refusals limits the rate of log messages about refused connections. A VM
// process can open connections beyond its limit in a loop, and could otherwise
// fill the log of the server.
//
// The first refusal is logged at once, and those that follow only as a number,
// once in each interval.
type refusals struct {
	// log writes a message. Its argument is the number of refusals since the
	// last message that have none of their own.
	log func(omitted int)
	mu  sync.Mutex
	// timer ends the current interval. It is nil if there was no message in the
	// last one.
	timer   *time.Timer
	omitted int
}

// add logs or counts a refusal.
func (r *refusals) add() {
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.timer != nil {
		r.omitted++
		return
	}
	r.log(0)
	r.timer = time.AfterFunc(refusalInterval, r.endInterval)
}

// endInterval logs the number of omitted refusals. This message starts another
// interval.
func (r *refusals) endInterval() {
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.timer == nil {
		return
	}
	if r.omitted == 0 {
		r.timer = nil
		return
	}
	r.log(r.omitted)
	r.omitted = 0
	r.timer.Reset(refusalInterval)
}

// close logs the number of omitted refusals without waiting for the interval.
// No message follows.
func (r *refusals) close() {
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.timer != nil {
		r.timer.Stop()
		r.timer = nil
	}
	if r.omitted > 0 {
		r.log(r.omitted)
		r.omitted = 0
	}
}
