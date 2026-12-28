package diskserver

import (
	"context"
	"fmt"
	"slices"
	"strings"
	"testing"
)

func TestUnreadFailuresUseLimitedMemory(t *testing.T) {
	const pieces = 10 * maxErrors
	client := newClient(pieces)
	for index := range pieces {
		client.tell(news{first: index, count: 1, failure: fmt.Sprintf("piece %d: the store is gone", index)})
	}
	if count := len(client.news); count != maxErrors+1 {
		t.Fatalf("%d reports are stored", count)
	}
	// The VM still learns about all pieces.
	expected := news{first: maxErrors, count: pieces - maxErrors, failure: "the piece cannot be fetched"}
	if last := client.news[maxErrors]; last != expected {
		t.Errorf("got %+v, want %+v", last, expected)
	}
}

func TestALongRangeIsRequestedCompletely(t *testing.T) {
	source := numbered(3 * piecesAtOnce)
	source.Fetch = func(ctx context.Context, _ int) ([]byte, error) {
		<-ctx.Done()
		return nil, ctx.Err()
	}
	var waited []int
	source.Waited = func(index int) { waited = append(waited, index) }
	kiln := attach(t, imageOf(t, source))
	kiln.want(1, 2*piecesAtOnce+1)
	kiln.Disconnect()
	if err := kiln.End(); err != nil {
		t.Error(err)
	}
	if count := len(waited); count != 2*piecesAtOnce+1 || !slices.IsSorted(waited) || waited[count-1] != count {
		t.Errorf("%d pieces were requested", count)
	}
}

func FuzzMessages(f *testing.F) {
	f.Add(`{"want":{"position":0,"size":8192}}`+"\n"+`{"want":{"position":4096,"size":4096}}`, true)
	f.Add(`{"want":{"position":-4096,"size":9223372036854775807}}`, true)
	f.Add(`{"want":null}`, true)
	f.Add(`{"failed":{}}`, false)
	f.Fuzz(func(t *testing.T, packets string, greets bool) {
		kiln := connect(t, t.Context(), serving(imageOf(t, numbered(3))))
		if greets {
			kiln.Say(helloImage)
		}
		// The connection of the test holds 100 packets.
		for _, packet := range strings.SplitN(packets, "\n", 90) {
			kiln.Say("%s", packet)
		}
		kiln.Disconnect()
		// The result depends on the messages.
		_ = kiln.End()
	})
}
