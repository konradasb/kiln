package messagesocket

import (
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"unicode"
)

const (
	// MaxMessageSize is the maximum size of a message.
	MaxMessageSize = 64 << 10
	// MaxFailureSize is the maximum size of an error message to the peer.
	MaxFailureSize = 4 << 10
)

// Failed reports that the sender cannot continue.
type Failed struct {
	Message string `json:"message"`
}

// Failure returns the message for an error.
func Failure(err error) *Failed {
	return &Failed{Message: Shorten(err)}
}

// Shorten returns the text of an error, limited to MaxFailureSize. Control
// characters become spaces, because the text can reach a terminal.
func Shorten(err error) string {
	message := err.Error()
	if len(message) > MaxFailureSize {
		// The limit can be within a character.
		message = strings.ToValidUTF8(message[:MaxFailureSize], "")
	}
	return strings.Map(func(character rune) rune {
		if unicode.IsControl(character) {
			return ' '
		}
		return character
	}, message)
}

// Parse parses a message, which is an object with a single field. Message is a
// struct with a pointer for each message type.
func Parse[Message comparable](packet []byte) (Message, error) {
	var message, unknown Message
	var fields map[string]json.RawMessage
	if err := json.Unmarshal(packet, &fields); err != nil {
		return message, fmt.Errorf("invalid message: %w", err)
	}
	if len(fields) != 1 {
		return message, fmt.Errorf("the message has %d fields instead of one", len(fields))
	}
	if err := json.Unmarshal(packet, &message); err != nil {
		return message, fmt.Errorf("invalid message: %w", err)
	}
	if message == unknown {
		return message, errors.New("unknown message")
	}
	return message, nil
}
