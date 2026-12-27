package memoryserver

import (
	"fmt"

	"github.com/konradasb/kiln/sdk/go/internal/messagesocket"
)

// version is the version of the protocol.
const version = 1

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
	Soon     *soon                 `json:"soon"`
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

// soon contains the ranges that the guest will probably access.
type soon struct {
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

// welcome is the response to hello.
type welcome struct {
	Version int `json:"version"`
}

// provide offers content in the file that is sent with it.
type provide struct {
	ID uint64 `json:"id"`
	part
	Offset int64 `json:"offset"`
}
