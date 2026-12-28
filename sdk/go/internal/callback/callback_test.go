package callback

import (
	"bytes"
	"errors"
	"log/slog"
	"strings"
	"testing"
)

func TestAPanicIsLoggedAndReturned(t *testing.T) {
	var log bytes.Buffer
	_, err := Call(slog.New(slog.NewTextHandler(&log, nil)), func() (int, error) { panic("no such key") })
	if !errors.Is(err, ErrPanic) {
		t.Errorf("got the error %v", err)
	}
	for _, expected := range []string{"no such key", "TestAPanicIsLoggedAndReturned"} {
		if !strings.Contains(log.String(), expected) {
			t.Errorf("the log does not contain %q: %s", expected, &log)
		}
	}
}

func TestTheResultIsReturned(t *testing.T) {
	if result, err := Call(nil, func() (int, error) { return 7, nil }); result != 7 || err != nil {
		t.Errorf("got %d and the error %v", result, err)
	}
}
