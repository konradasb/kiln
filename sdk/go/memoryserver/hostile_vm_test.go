package memoryserver

import (
	"context"
	"errors"
	"strings"
	"testing"

	"github.com/konradasb/kiln/sdk/go/internal/callback"
)

func TestAPanicEndsTheConnection(t *testing.T) {
	broken := func(change func(*Memory)) func(context.Context, VM) (*Memory, error) {
		memory := numbered(2)
		change(memory)
		return func(context.Context, VM) (*Memory, error) { return memory, nil }
	}
	for name, open := range map[string]func(context.Context, VM) (*Memory, error){
		"Open": func(context.Context, VM) (*Memory, error) { panic("a broken Open") },
		"Fetch": broken(func(m *Memory) {
			m.Fetch = func(context.Context, int) (Chunk, error) { panic("a broken Fetch") }
		}),
		"IsZero": broken(func(m *Memory) { m.IsZero = func(int) bool { panic("a broken IsZero") } }),
		"Waited": broken(func(m *Memory) { m.Waited = func(int) { panic("a broken Waited") } }),
	} {
		t.Run(name, func(t *testing.T) {
			kiln := connect(t, t.Context(), &Server{Open: open})
			kiln.Say(`{"hello":{"versions":[1],"memory_bytes":8192,"window":64}}`)
			kiln.Want(0, pageSize)
			answer := kiln.Hear()
			if answer.Welcome != nil {
				answer = kiln.Hear()
			}
			if answer.Failed == nil || !strings.HasSuffix(answer.Failed.Message, callback.ErrPanic.Error()) {
				t.Errorf("got %+v", answer)
			}
			if err := kiln.End(); !errors.Is(err, callback.ErrPanic) {
				t.Errorf("the server returned %v", err)
			}
		})
	}
}

func FuzzMessages(f *testing.F) {
	f.Add(`{"want":{"position":0,"size":8192}}`+"\n"+`{"taken":{"id":1}}`, true)
	f.Add(`{"soon":{"ranges":[{"position":0,"size":12288},{"position":4096,"size":4096}]}}`, true)
	f.Add(`{"want":{"position":-4096,"size":9223372036854775807}}`, true)
	f.Add(`{"soon":null}`+"\n"+`{"complete":{}}`, true)
	f.Add(`{"hello":{"versions":[1],"memory_bytes":-4096,"window":1}}`, false)
	f.Fuzz(func(t *testing.T, packets string, greets bool) {
		kiln := connect(t, t.Context(), serving(numbered(3)))
		if greets {
			kiln.Say(`{"hello":{"versions":[1],"memory_bytes":12288,"window":64}}`)
		}
		// The connection of the test holds 100 packets.
		for _, packet := range strings.SplitN(packets, "\n", 90) {
			kiln.Say("%s", packet)
		}
		kiln.Disconnect()
		if err := kiln.End(); errors.Is(err, callback.ErrPanic) {
			t.Error(err)
		}
	})
}
