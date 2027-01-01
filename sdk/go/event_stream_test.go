package kiln

import (
	"context"
	"errors"
	"fmt"
	"net"
	"net/http"
	"slices"
	"strings"
	"testing"
	"time"
)

// vmNotFound is the response for a VM that no longer exists.
const vmNotFound = `{"code":"KILN-E0302","detail":"No","status":404}`

// tooManyStreams is the response of a server with too many event streams.
const tooManyStreams = `{"code":"KILN-E0104","detail":"No","status":503}`

// answer is the status and the body of a response. The status 0 closes the
// connection without a response.
type answer struct {
	status int
	body   string
}

// startedEvent returns an event in the stream.
func startedEvent(id int) string {
	return fmt.Sprintf(`data: {"id":%d,"type":"started"}`+"\n\n", id)
}

// answerInOrder returns a client for a server that gives each answer once. Then
// the VM no longer exists.
func answerInOrder(t *testing.T, answers ...answer) (*Client, func() []fakeRequest) {
	t.Helper()
	return fakeKiln(t, func(fakeRequest) (int, string) {
		if len(answers) == 0 {
			return http.StatusNotFound, vmNotFound
		}
		next := answers[0]
		answers = answers[1:]
		return next.status, next.body
	})
}

// follow returns the numbers of all events after one, and the error at the end.
func follow(ctx context.Context, client *Client, after uint64) ([]uint64, error) {
	var ids []uint64
	for event, err := range client.Events(ctx, "web", after) {
		if err != nil {
			return ids, err
		}
		ids = append(ids, event.ID)
	}
	return ids, nil
}

func TestEventsHaveTheirProperties(t *testing.T) {
	client, requests := answerInOrder(t, answer{200, ": hello\n\n" +
		`id: 5` + "\n" + `data: {"id":5,"time":"2026-12-23T01:02:03Z","type":"new-kind"}` + "\n\n" +
		`data:{"id":6,"time":"2026-12-23T01:02:03Z","type":"snapshot-progress",` +
		`"snapshot":"a1","written":"1GiB","size":"4GiB"}` + "\n\n" +
		`data:{"id":7,"time":"2026-12-23T01:02:03Z","type":"stopped",` +
		`"stop":{"reason":"crashed"}}` + "\n\n"})
	var seen []string
	for event, err := range client.Events(t.Context(), "web", 4) {
		if err != nil {
			t.Fatal(err)
		}
		seen = append(seen, fmt.Sprint(event.ID, event.Type))
		if event.Type == EventSnapshotProgress &&
			(event.Snapshot != "a1" || event.Written != GiB || event.Size != 4*GiB) {
			t.Errorf("got %+v", event)
		}
	}
	if got := strings.Join(seen, " "); got != "5new-kind 6snapshot-progress 7stopped" {
		t.Error(got)
	}
	request := requests()[0]
	if request.line != "GET /v1/vms/web/events" || request.header.Get("Last-Event-ID") != "4" {
		t.Errorf("got %s %v", request.line, request.header)
	}
}

func TestEventsContinueAfterTheLastOneOnAnotherConnection(t *testing.T) {
	t.Parallel()
	client, requests := answerInOrder(t,
		answer{200, startedEvent(5)},
		answer{503, tooManyStreams},
		// The response of a gateway without a connection to the VM.
		answer{502, "<html>"},
		answer{},
		answer{200, startedEvent(6) + `data: {"id":7,"ty`},
		answer{200, startedEvent(7)},
	)
	ids, err := follow(t.Context(), client, 0)
	if err != nil || !slices.Equal(ids, []uint64{5, 6, 7}) {
		t.Error(ids, err)
	}
	var after []string
	for _, request := range requests() {
		after = append(after, request.header.Get("Last-Event-ID"))
	}
	if !slices.Equal(after, []string{"", "5", "5", "5", "5", "6", "7"}) {
		t.Errorf("got %q", after)
	}
}

func TestEventsContinueAfterAnIncompleteChunk(t *testing.T) {
	isCut := false
	socket := serveConnections(t, func(conn *net.UnixConn) {
		if _, ok := readFakeRequest(t, conn); !ok {
			return
		}
		if isCut {
			writeAnswer(conn, http.StatusNotFound, vmNotFound)
			return
		}
		isCut = true
		fmt.Fprintf(conn, "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n%x\r\n%s\r\n9\r\nda",
			len(startedEvent(1)), startedEvent(1))
	})
	ids, err := follow(t.Context(), NewClient(socket), 0)
	if err != nil || !slices.Equal(ids, []uint64{1}) {
		t.Error(ids, err)
	}
}

func TestEventsEndWithTheProcess(t *testing.T) {
	socket := scratch(t) + "/socket"
	listener, err := net.ListenUnix("unix", &net.UnixAddr{Name: socket, Net: "unix"})
	if err != nil {
		t.Fatal(err)
	}
	go func() {
		conn, err := listener.AcceptUnix()
		if err != nil {
			t.Error(err)
			return
		}
		readFakeRequest(t, conn)
		listener.Close()
		writeAnswer(conn, 200, startedEvent(1))
		conn.Close()
	}()
	ids, err := follow(t.Context(), NewClient(socket), 0)
	if err != nil || !slices.Equal(ids, []uint64{1}) {
		t.Error(ids, err)
	}
}

func TestAFullServerIsAskedAgainForALimitedTime(t *testing.T) {
	t.Parallel()
	full := answer{503, tooManyStreams}
	client, _ := answerInOrder(t, full, answer{200, startedEvent(1)})
	if ids, err := follow(t.Context(), client, 0); err != nil || !slices.Equal(ids, []uint64{1}) {
		t.Error(ids, err)
	}

	client, requests := answerInOrder(t, full, full, full, full, full)
	_, err := follow(t.Context(), client, 0)
	if !errors.Is(err, ErrHostExhausted) || len(requests()) != 5 {
		t.Error(len(requests()), err)
	}

	ctx, cancel := context.WithTimeout(t.Context(), 50*time.Millisecond)
	defer cancel()
	client, _ = answerInOrder(t, full)
	if _, err := follow(ctx, client, 0); !errors.Is(err, context.DeadlineExceeded) {
		t.Error(err)
	}

	// Another request with this code may have had an effect.
	client, requests = answerInOrder(t, full)
	_, err = client.Start(t.Context(), "web")
	if !errors.Is(err, ErrHostExhausted) || len(requests()) != 1 {
		t.Error(len(requests()), err)
	}
}

func TestALastingFailureEndsTheEvents(t *testing.T) {
	t.Parallel()
	full := answer{503, tooManyStreams}
	client, _ := answerInOrder(t, answer{200, startedEvent(1)}, full, full, full, full, full)
	ids, err := follow(t.Context(), client, 0)
	if !errors.Is(err, ErrHostExhausted) || !slices.Equal(ids, []uint64{1}) {
		t.Error(ids, err)
	}
	// A refused connection does not become an accepted one.
	client, requests := answerInOrder(t, answer{200, startedEvent(1)}, answer{401, ""})
	_, err = follow(t.Context(), client, 0)
	if !errors.Is(err, ErrAccessDenied) || len(requests()) != 2 {
		t.Error(len(requests()), err)
	}
}
