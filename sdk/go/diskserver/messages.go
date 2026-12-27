package diskserver

import "github.com/konradasb/kiln/sdk/go/internal/messagesocket"

// version is the version of the protocol.
const version = 1

// part is a range of the disk in bytes.
type part struct {
	Position int64 `json:"position"`
	Size     int64 `json:"size"`
}

// fromKiln is a message from Kiln. Exactly one of its fields is set.
type fromKiln struct {
	Hello  *hello                `json:"hello"`
	Want   *part                 `json:"want"`
	Failed *messagesocket.Failed `json:"failed"`
}

// hello is the first message from Kiln.
type hello struct {
	Versions []int  `json:"versions"`
	Image    string `json:"image"`
}

// toKiln is a message to Kiln. Exactly one of its fields is set.
type toKiln struct {
	Welcome     *welcome              `json:"welcome,omitempty"`
	Ready       *part                 `json:"ready,omitempty"`
	Unavailable *unavailable          `json:"unavailable,omitempty"`
	Failed      *messagesocket.Failed `json:"failed,omitempty"`
}

// welcome is the response to hello. The cache file is sent with it.
type welcome struct {
	Version    int   `json:"version"`
	DiskBytes  int64 `json:"disk_bytes"`
	PieceBytes int64 `json:"piece_bytes"`
}

// unavailable reports a range that cannot be fetched.
type unavailable struct {
	part
	Message string `json:"message"`
}
