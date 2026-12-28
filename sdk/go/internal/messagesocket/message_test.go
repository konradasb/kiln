package messagesocket

import (
	"errors"
	"strings"
	"testing"
)

func TestErrorsAreShortened(t *testing.T) {
	for message, expected := range map[string]string{
		"no\x1b[2J chunk\n": "no [2J chunk ",
		// The limit is within the last character.
		"no" + strings.Repeat("€", MaxFailureSize): "no" + strings.Repeat("€", (MaxFailureSize-2)/3),
	} {
		if short := Shorten(errors.New(message)); short != expected {
			t.Errorf("got %q, want %q", short, expected)
		}
	}
}
