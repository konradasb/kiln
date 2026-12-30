package callback

import (
	"bytes"
	"errors"
	"log/slog"
	"strings"
	"sync"
	"testing"
	"testing/synctest"
	"time"

	"github.com/konradasb/kiln/sdk/go/internal/limitedlog"
)

func TestAPanicIsLoggedAndReturned(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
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
		// The next run of the test starts without a limit.
		time.Sleep(limitedlog.Interval + time.Second)
	})
}

// messages contains what a log has written since the last call of take.
type messages struct {
	mu   sync.Mutex
	text strings.Builder
}

func (m *messages) Write(data []byte) (int, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	return m.text.Write(data)
}

func (m *messages) take() string {
	m.mu.Lock()
	defer m.mu.Unlock()
	defer m.text.Reset()
	return m.text.String()
}

func TestALoopOfPanicsWritesOneMessagePerInterval(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		var written messages
		log := slog.New(slog.NewTextHandler(&written, nil))
		var missing []int
		for range 100 {
			for _, function := range []func() (int, error){
				func() (int, error) { panic("one") },
				func() (int, error) { return missing[1], nil },
			} {
				if _, err := Call(log, function); !errors.Is(err, ErrPanic) {
					t.Errorf("got the error %v", err)
				}
			}
		}
		for _, omitted := range []string{"", "omitted=99"} {
			messages := written.take()
			// Many panics of one function do not hide those of another.
			for _, value := range []string{"panic=one", `panic="runtime error: index out of range`} {
				if strings.Count(messages, value) != 1 {
					t.Errorf("the log does not contain %q once: %s", value, messages)
				}
			}
			if omitted != "" && strings.Count(messages, omitted) != 2 {
				t.Errorf("the log does not contain %q twice: %s", omitted, messages)
			}
			time.Sleep(limitedlog.Interval + time.Second)
			synctest.Wait()
		}
	})
}

func TestEachServerLogsItsOwnPanics(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		fail := func() (int, error) { panic("no such key") }
		var written [2]messages
		var servers []*slog.Logger
		for index := range written {
			servers = append(servers, slog.New(slog.NewTextHandler(&written[index], nil)))
		}
		for range 3 {
			for _, server := range servers {
				_, _ = Call(server, fail)
			}
		}
		for _, omitted := range []string{"no such key", "omitted=2"} {
			for index := range written {
				if text := written[index].take(); strings.Count(text, omitted) != 1 {
					t.Errorf("server %d has not logged %q once: %s", index, omitted, text)
				}
			}
			time.Sleep(limitedlog.Interval + time.Second)
			synctest.Wait()
		}
		// The first interval without a panic ends the limit.
		time.Sleep(limitedlog.Interval)
		synctest.Wait()
		logs.Range(func(_, _ any) bool {
			t.Error("the log of a server is still in memory")
			return false
		})
	})
}

func TestTheResultIsReturned(t *testing.T) {
	if result, err := Call(nil, func() (int, error) { return 7, nil }); result != 7 || err != nil {
		t.Errorf("got %d and the error %v", result, err)
	}
}
