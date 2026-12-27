package kiln

import (
	"bytes"
	"context"
	"errors"
	"io"
	"net"
	"net/http"
	"os"
	"strings"
	"syscall"
	"testing"
	"time"
)

const connectRequest = `{"connect":{"port":80}}`

// dialFake connects to a server that converse simulates.
func dialFake(t *testing.T, converse func(fakeGuest)) *GuestConn {
	t.Helper()
	agent := fakeAgent(t, func(guest fakeGuest) {
		guest.expect(messageRequest, connectRequest)
		guest.say(messageConnected, "{}")
		converse(guest)
	})
	conn, err := agent.Dial(t.Context(), 80)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { conn.Close() })
	return conn
}

// receiveInput returns the data of the client, and whether it is complete.
func (g fakeGuest) receiveInput() (int, bool) {
	size := 0
	for {
		kind, content, err := readMessage(g.conn)
		if err != nil {
			return size, false
		}
		if kind != messageInput {
			g.t.Errorf("unexpected message of kind %d", kind)
		}
		if len(content) == 0 {
			return size, true
		}
		size += len(content)
	}
}

func TestAServerCanRespondAfterTheEndOfTheRequest(t *testing.T) {
	const size = 1_000_000
	conn := dialFake(t, func(guest fakeGuest) {
		if got, isComplete := guest.receiveInput(); got != size || !isComplete {
			t.Errorf("got %d bytes, complete: %v", got, isComplete)
		}
		guest.say(messageOutput, "hello ")
		guest.say(messageOutput, "world")
		guest.say(messageOutput, "")
	})
	if count, err := conn.Write(make([]byte, size)); count != size || err != nil {
		t.Fatal(count, err)
	}
	if err := conn.CloseWrite(); err != nil {
		t.Fatal(err)
	}
	if _, err := conn.Write([]byte("more")); !errors.Is(err, net.ErrClosed) {
		t.Errorf("a write after the end: %v", err)
	}
	response, err := io.ReadAll(conn)
	if string(response) != "hello world" || err != nil {
		t.Errorf("got %q: %v", response, err)
	}
}

func TestACloseEndsTheData(t *testing.T) {
	type received struct {
		size       int
		isComplete bool
	}
	results := make(chan received, 1)
	conn := dialFake(t, func(guest fakeGuest) {
		time.Sleep(50 * time.Millisecond)
		size, isComplete := guest.receiveInput()
		results <- received{size, isComplete}
	})
	// The buffers are full.
	conn.SetWriteDeadline(time.Now().Add(20 * time.Millisecond))
	sent, err := conn.Write(make([]byte, 10_000_000))
	if !errors.Is(err, os.ErrDeadlineExceeded) {
		t.Fatal(err)
	}
	if err := conn.Close(); err != nil {
		t.Fatal(err)
	}
	if got := <-results; got != (received{sent, true}) {
		t.Errorf("got %+v, sent %d", got, sent)
	}
}

func TestALostConnectionIsNotTheEndOfTheData(t *testing.T) {
	read := func(end func(fakeGuest)) error {
		conn := dialFake(t, func(guest fakeGuest) {
			guest.say(messageOutput, "half")
			end(guest)
		})
		content, err := io.ReadAll(conn)
		if string(content) != "half" || err == nil {
			t.Errorf("got %q: %v", content, err)
		}
		if _, again := conn.Read(make([]byte, 1)); again != err {
			t.Errorf("got %v after %v", again, err)
		}
		return err
	}
	if err := read(func(fakeGuest) {}); !errors.Is(err, io.ErrUnexpectedEOF) {
		t.Error(err)
	}
	err := read(func(guest fakeGuest) {
		guest.say(messageRefused, `{"reason":"connection-reset","message":"reset"}`)
	})
	if !errors.Is(err, syscall.ECONNRESET) {
		t.Error(err)
	}
	err = read(func(guest fakeGuest) { guest.say(messageEnded, `{"exited":0}`) })
	if !errors.Is(err, ErrAgentProtocol) {
		t.Error(err)
	}
}

func TestADeadlineLosesNoData(t *testing.T) {
	conn := dialFake(t, func(guest fakeGuest) {
		for _, part := range []string{"\x05\x04\x00", "\x00\x00te", "xt"} {
			io.WriteString(guest.conn, part)
			time.Sleep(20 * time.Millisecond)
		}
	})
	timeouts := 0
	for {
		conn.SetReadDeadline(time.Now().Add(time.Millisecond))
		content := make([]byte, 10)
		count, err := conn.Read(content)
		if errors.Is(err, os.ErrDeadlineExceeded) {
			timeouts++
			continue
		}
		if string(content[:count]) != "text" || err != nil || timeouts == 0 {
			t.Errorf("got %q after %d timeouts: %v", content[:count], timeouts, err)
		}
		return
	}
}

func TestADialWaitsForTheServer(t *testing.T) {
	attempts := 0
	agent := fakeAgent(t, func(guest fakeGuest) {
		guest.expect(messageRequest, connectRequest)
		if attempts++; attempts < 3 {
			guest.say(messageRefused, `{"reason":"port-closed","message":"nobody"}`)
			return
		}
		guest.say(messageConnected, "{}")
	})
	conn, err := agent.Dial(t.Context(), 80)
	if err != nil {
		t.Fatal(err)
	}
	conn.Close()
}

func TestADialSaysWhyItFailed(t *testing.T) {
	refuse := func(reason string) func(fakeGuest) {
		return func(guest fakeGuest) {
			// The time limit of the dial can close the connection of the last attempt at any
			// moment.
			kind, request, err := readMessage(guest.conn)
			if err != nil {
				return
			}
			if kind != messageRequest || string(request) != connectRequest {
				t.Errorf("got message %d %q", kind, request)
			}
			writeMessage(guest.conn, messageRefused, []byte(`{"reason":"`+reason+`","message":"no"}`))
		}
	}
	silent := func(guest fakeGuest) { guest.receiveInput() }
	for name, test := range map[string]struct {
		converse func(fakeGuest)
		want     error
	}{
		"closed": {refuse("port-closed"), ErrPortClosed},
		"old":    {refuse("invalid-request"), ErrAgentTooOld},
		"silent": {silentAfterRequest(silent), context.DeadlineExceeded},
	} {
		agent := fakeAgent(t, test.converse)
		WithPatience(50 * time.Millisecond)(agent)
		if conn, err := agent.Dial(t.Context(), 80); conn != nil || !errors.Is(err, test.want) {
			t.Errorf("%s: %v", name, err)
		}
	}
}

// silentAfterRequest reads the request, and leaves the rest to converse.
func silentAfterRequest(converse func(fakeGuest)) func(fakeGuest) {
	return func(guest fakeGuest) {
		guest.expect(messageRequest, connectRequest)
		converse(guest)
	}
}

func TestAnHTTPClientCanUseADial(t *testing.T) {
	agent := fakeAgent(t, func(guest fakeGuest) {
		guest.expect(messageRequest, connectRequest)
		guest.say(messageConnected, "{}")
		_, request, err := readMessage(guest.conn)
		if err != nil || !bytes.HasPrefix(request, []byte("GET /page HTTP/1.1\r\n")) {
			t.Errorf("got %q: %v", request, err)
		}
		guest.say(messageOutput, "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nhello")
		guest.say(messageOutput, "")
	})
	client := http.Client{Transport: &http.Transport{
		DialContext: func(ctx context.Context, _, _ string) (net.Conn, error) {
			return agent.Dial(ctx, 80)
		},
	}}
	response, err := client.Get("http://guest/page")
	if err != nil {
		t.Fatal(err)
	}
	defer response.Body.Close()
	body, err := io.ReadAll(response.Body)
	if !strings.Contains(string(body), "hello") || err != nil {
		t.Errorf("got %q: %v", body, err)
	}
}
