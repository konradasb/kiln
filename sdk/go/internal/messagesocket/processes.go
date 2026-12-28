package messagesocket

import "sync"

// invisible is the ID of a process outside the PID namespace of this one.
const invisible = 0

// processes counts the connections of each process. Each connection uses open
// files of the server, so one VM process could otherwise use all of them.
//
// A limit for all connections together would not help, because one process could
// use it up too.
type processes struct {
	// limit is the maximum number of connections of a process.
	limit  int
	mu     sync.Mutex
	counts map[int32]int
}

// enter counts a connection of the process with this ID. It returns false if the
// process has reached the limit. Invisible processes have no limit, because
// their VMs would share it.
func (p *processes) enter(process int32) bool {
	if process == invisible {
		return true
	}
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.counts[process] >= p.limit {
		return false
	}
	if p.counts == nil {
		p.counts = make(map[int32]int)
	}
	p.counts[process]++
	return true
}

// leave ends the count of a connection after enter returned true.
func (p *processes) leave(process int32) {
	if process == invisible {
		return
	}
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.counts[process]--; p.counts[process] == 0 {
		delete(p.counts, process)
	}
}
