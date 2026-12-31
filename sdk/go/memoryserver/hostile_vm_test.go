package memoryserver

import (
	"context"
	"errors"
	"runtime"
	"slices"
	"strings"
	"testing"

	"github.com/konradasb/kiln/sdk/go/internal/callback"
)

func TestALargeWindowIsReduced(t *testing.T) {
	memory := numbered(2 * maxWindow)
	kiln := connect(t, t.Context(), serving(memory))
	kiln.greet(memory.Size, 1_000_000)
	kiln.Want(0, memory.Size)
	for range maxWindow {
		kiln.hearOffer()
	}
	kiln.HearNothing()
}

func TestTheMemorySizeOfAVMIsLimited(t *testing.T) {
	// This function uses the size that the VM names.
	kiln := connect(t, t.Context(), &Server{Open: func(_ context.Context, vm VM) (*Memory, error) {
		memory := numbered(0)
		memory.Size = vm.MemoryBytes
		return memory, nil
	}})
	kiln.Say(`{"hello":{"versions":[1],"memory_bytes":%d,"window":64}}`, int64(1)<<62)
	if failure := kiln.hearFailure(); failure != "the memory has more than 67108864 chunks" {
		t.Error(failure)
	}
}

func TestOverlappingRangesUseLimitedMemory(t *testing.T) {
	const chunks = 1 << 20
	memory := numbered(chunks)
	memory.Fetch = func(ctx context.Context, index int) (Chunk, error) {
		if index == 0 {
			return Zeros(), nil
		}
		<-ctx.Done()
		return Chunk{}, ctx.Err()
	}
	kiln := connect(t, t.Context(), serving(memory))
	kiln.greet(memory.Size, 64)
	var before, after runtime.MemStats
	runtime.ReadMemStats(&before)
	const ranges = 1000
	all := `{"position":4096,"size":4294963200}`
	kiln.Say(`{"soon":{"ranges":[%s]}}`, strings.Repeat(all+",", ranges-1)+all)
	kiln.Want(0, pageSize)
	if zeros := kiln.Hear().Zeros; zeros == nil || zeros.Position != 0 {
		t.Errorf("got %+v", zeros)
	}
	runtime.ReadMemStats(&after)
	if size := after.TotalAlloc - before.TotalAlloc; size > 4<<20 {
		t.Errorf("the server allocated %d bytes for a message", size)
	}
}

func TestTheWorkForOverlappingRangesIsLimited(t *testing.T) {
	chunks := slices.Collect(firstChunks([]chunkRange{{1, 4}, {2, 3}, {0, 4}, {0, 4}}, 6))
	if !slices.Equal(chunks, []int{1, 2, 3, 2, 0, 1}) {
		t.Errorf("got the chunks %v", chunks)
	}
}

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
	f.Add(`{"present":{"ranges":[{"position":0,"size":4096},{"position":0,"size":12288}]}}`+"\n"+
		`{"want":{"position":0,"size":12288}}`, true)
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

func TestTheLastMessageOfAVMIsReported(t *testing.T) {
	server := &Server{Open: func(context.Context, VM) (*Memory, error) { return numbered(4), nil }}
	for message, reason := range map[string]string{
		`{"failed":{"message":"no memory"}}`: "no memory",
		`{"taken":{"id":9}}`:                 "unknown offer 9",
		`{"goodbye":{}}`:                     "unknown message",
	} {
		// The order of the message and the disconnect varies in the server.
		for range 100 {
			kiln := connect(t, t.Context(), server)
			kiln.greet(4*pageSize, 4)
			kiln.Say("%s", message)
			kiln.Disconnect()
			if err := kiln.End(); err == nil || !strings.Contains(err.Error(), reason) {
				t.Fatalf("%s: got the error %v", message, err)
			}
		}
	}
}
