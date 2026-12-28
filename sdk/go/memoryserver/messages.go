package memoryserver

import (
	"fmt"

	"github.com/konradasb/kiln/sdk/go/internal/messagesocket"
)

const (
	// firstVersion is the first version of the protocol. A VM does not survive the
	// end of its server.
	firstVersion = 1
	// reconnectionVersion is the version in which a VM connects to the next server
	// if the memory has an identity.
	reconnectionVersion = 2
)

// part is a range of guest memory in bytes.
type part struct {
	Position int64 `json:"position"`
	Size     int64 `json:"size"`
}

// check verifies that the range is aligned to pages and within the memory size.
func (p part) check(memory int64) error {
	aligned := p.Position%pageSize == 0 && p.Size%pageSize == 0
	if !aligned || p.Position < 0 || p.Size <= 0 || p.Size > memory-p.Position {
		return fmt.Errorf("the range of %d bytes at %d is invalid", p.Size, p.Position)
	}
	return nil
}

// fromKiln is a message from Kiln. Exactly one of its fields is set.
type fromKiln struct {
	Hello    *hello                `json:"hello"`
	Want     *part                 `json:"want"`
	Soon     *ranges               `json:"soon"`
	Present  *ranges               `json:"present"`
	Taken    *taken                `json:"taken"`
	Complete *struct{}             `json:"complete"`
	Failed   *messagesocket.Failed `json:"failed"`
}

// hello is the first message from Kiln.
type hello struct {
	Versions    []int  `json:"versions"`
	Snapshot    string `json:"snapshot"`
	MemoryBytes int64  `json:"memory_bytes"`
	Window      int    `json:"window"`
}

// ranges contains the ranges that the guest will probably access, or those that
// it already has.
type ranges struct {
	Ranges []part `json:"ranges"`
}

// taken reports that the file of an offer is no longer needed.
type taken struct {
	ID uint64 `json:"id"`
}

// toKiln is a message to Kiln. Exactly one of its fields is set.
type toKiln struct {
	Welcome *welcome              `json:"welcome,omitempty"`
	Provide *provide              `json:"provide,omitempty"`
	Zeros   *part                 `json:"zeros,omitempty"`
	Failed  *messagesocket.Failed `json:"failed,omitempty"`
}

// welcome is the response to hello. The first version has no other fields.
type welcome struct {
	Version     int    `json:"version"`
	MemoryBytes int64  `json:"memory_bytes,omitempty"`
	Identity    string `json:"identity,omitempty"`
}

// provide offers content in the file that is sent with it.
type provide struct {
	ID uint64 `json:"id"`
	part
	Offset int64 `json:"offset"`
}
