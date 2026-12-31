package diskserver

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"log/slog"
	"slices"
	"strings"
	"testing"
	"testing/synctest"

	"github.com/konradasb/kiln/sdk/go/internal/callback"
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

func TestVMsTakeTurns(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		fetch := make(chan int)
		source := numbered(100)
		source.Parallel = 1
		source.Fetch = func(ctx context.Context, index int) ([]byte, error) {
			select {
			case fetch <- index:
				return piece(index), nil
			case <-ctx.Done():
				return nil, ctx.Err()
			}
		}
		image := imageOf(t, source)
		greedy, modest, leaving := attach(t, image), attach(t, image), attach(t, image)
		greedy.want(0, 90)
		synctest.Wait()
		// Two VMs want the pieces 3 and 4.
		modest.want(3, 2)
		modest.want(95, 2)
		synctest.Wait()
		leaving.want(97, 3)
		synctest.Wait()
		leaving.Disconnect()
		synctest.Wait()
		var fetched []int
		for range 9 {
			fetched = append(fetched, <-fetch)
			synctest.Wait()
		}
		if !slices.Equal(fetched, []int{0, 3, 1, 4, 2, 95, 5, 96, 6}) {
			t.Errorf("got the pieces %v", fetched)
		}
		for _, kiln := range []*fakeKiln{greedy, modest} {
			kiln.Disconnect()
		}
	})
}

func TestAPanicEndsOnlyItsConnection(t *testing.T) {
	source := numbered(3)
	source.Waited = func(index int) {
		if index == 1 {
			panic("a broken Waited")
		}
	}
	source.Fetch = func(_ context.Context, index int) ([]byte, error) {
		if index == 2 {
			panic("a broken Fetch")
		}
		return piece(index), nil
	}
	image := imageOf(t, source)
	first, second := attach(t, image), attach(t, image)
	first.want(1, 1)
	if err := first.End(); !errors.Is(err, callback.ErrPanic) {
		t.Errorf("the server returned %v", err)
	}
	second.want(2, 1)
	for {
		answer := second.Hear()
		// The piece of the first VM can arrive earlier.
		if answer.Ready != nil {
			continue
		}
		if answer.Unavailable == nil || !strings.Contains(answer.Unavailable.Message, "panicked") {
			t.Errorf("got %+v", answer)
		}
		break
	}
	second.want(0, 1)
	for !slices.Contains(second.hearReady(1), 0) {
	}

	broken := &Server{Open: func(context.Context, string) (*Image, error) { panic("a broken Open") }}
	kiln := connect(t, t.Context(), broken)
	kiln.Say(helloImage)
	if answer := kiln.Hear(); answer.Failed == nil || answer.Failed.Message != callback.ErrPanic.Error() {
		t.Errorf("got %+v", answer)
	}
}

func TestThePanicOfAFetchIsInTheLogOfTheServer(t *testing.T) {
	source := numbered(1)
	source.Fetch = func(context.Context, int) ([]byte, error) { panic("no such store") }
	var log bytes.Buffer
	server := serving(imageOf(t, source))
	server.Log = slog.New(slog.NewTextHandler(&log, nil))
	kiln := connect(t, t.Context(), server)
	kiln.Say(helloImage)
	kiln.Hear()
	kiln.want(0, 1)
	// The report follows the entry in the log.
	kiln.Hear()
	if !strings.Contains(log.String(), "no such store") {
		t.Errorf("the log contains %q", log.String())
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
		if err := kiln.End(); errors.Is(err, callback.ErrPanic) {
			t.Error(err)
		}
	})
}

func TestTheLastMessageOfAVMIsReported(t *testing.T) {
	for message, reason := range map[string]string{
		`{"failed":{"message":"another cache file"}}`: "another cache file",
		`{"want":{"position":1,"size":1}}`:            "is invalid",
		`{"goodbye":{}}`:                              "unknown message",
	} {
		// The order of the message and the disconnect varies in the server.
		for range 100 {
			kiln := attach(t, imageOf(t, numbered(1)))
			kiln.Say("%s", message)
			kiln.Disconnect()
			if err := kiln.End(); err == nil || !strings.Contains(err.Error(), reason) {
				t.Fatalf("%s: got the error %v", message, err)
			}
		}
	}
}
