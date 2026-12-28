package kiln

import (
	"context"
	"errors"
	"io"
	"net"
	"net/http"
	"testing"
	"time"
)

// debuggerClients returns a client of a VM on this host and one of a VM behind a
// gateway. Both VMs accept a debugger with this response, and call converse with
// the connection.
func debuggerClients(t *testing.T, response string, converse func(net.Conn)) map[string]*Client {
	t.Helper()
	accept := func(conn net.Conn, line string, header http.Header) {
		if line != "GET /v1/vms/web/debugger" || header.Get("Upgrade") != "kiln-debugger" {
			t.Errorf("got %s with %v", line, header)
		}
		conn.SetDeadline(time.Now().Add(10 * time.Second))
		io.WriteString(conn, response)
		converse(conn)
	}
	socket := serveConnections(t, func(conn *net.UnixConn) {
		if request, ok := readFakeRequest(t, conn); ok {
			accept(conn, request.line, request.header)
		}
	})
	gateway := gatewayClient(t, validToken, func(w http.ResponseWriter, r *http.Request) {
		conn, _, err := w.(http.Hijacker).Hijack()
		if err != nil {
			t.Error(err)
			return
		}
		defer conn.Close()
		accept(conn, r.Method+" "+r.URL.Path, r.Header)
	})
	return map[string]*Client{"socket": NewClient(socket), "gateway": gateway}
}

const debuggerAccepted = "HTTP/1.1 101 Switching Protocols\r\nConnection: upgrade\r\n" +
	"Upgrade: kiln-debugger\r\n\r\n"

func TestADebuggerExchangesPackets(t *testing.T) {
	// The first byte of the protocol arrives together with the response.
	clients := debuggerClients(t, debuggerAccepted+"+", func(conn net.Conn) {
		packet := make([]byte, 5)
		io.ReadFull(conn, packet)
		conn.Write(packet)
	})
	for name, client := range clients {
		t.Run(name, func(t *testing.T) {
			ctx, cancel := context.WithCancel(t.Context())
			debugger, err := client.Debugger(ctx, "web")
			if err != nil {
				t.Fatal(err)
			}
			defer debugger.Close()
			// The context no longer applies.
			cancel()
			io.WriteString(debugger, "$?#3f")
			// The VM ends the connection after its reply.
			if output, err := io.ReadAll(debugger); err != nil || string(output) != "+$?#3f" {
				t.Errorf("got %q, %v", output, err)
			}
		})
	}
}

func TestAClosedDebuggerDetaches(t *testing.T) {
	ended := make(chan error, 1)
	clients := debuggerClients(t, debuggerAccepted, func(conn net.Conn) {
		_, err := conn.Read(make([]byte, 1))
		ended <- err
	})
	for name, client := range clients {
		t.Run(name, func(t *testing.T) {
			debugger, err := client.Debugger(t.Context(), "web")
			if err != nil {
				t.Fatal(err)
			}
			// A debugger can limit its wait for the guest.
			debugger.SetReadDeadline(time.Now().Add(time.Millisecond))
			var timeout net.Error
			if _, err := debugger.Read(make([]byte, 1)); !errors.As(err, &timeout) ||
				!timeout.Timeout() {
				t.Errorf("got %v", err)
			}
			if err := debugger.Close(); err != nil {
				t.Error(err)
			}
			if err := <-ended; !errors.Is(err, io.EOF) {
				t.Errorf("got %v", err)
			}
		})
	}
}

func TestASecondDebuggerIsRefused(t *testing.T) {
	const problem = `{"title":"A debugger is attached to the VM","status":409,"code":"KILN-E0315"}`
	refuse := func(w http.ResponseWriter, _ *http.Request) {
		w.WriteHeader(http.StatusConflict)
		io.WriteString(w, problem)
	}
	local, _ := fakeKiln(t, func(fakeRequest) (int, string) { return http.StatusConflict, problem })
	for name, client := range map[string]*Client{
		"socket": local, "gateway": gatewayClient(t, validToken, refuse),
	} {
		if _, err := client.Debugger(t.Context(), "web"); !errors.Is(err, ErrDebuggerAttached) {
			t.Errorf("%s: got %v", name, err)
		}
	}
	// A successful response without an upgrade is invalid.
	client, _ := fakeKiln(t, func(fakeRequest) (int, string) { return http.StatusOK, "{}" })
	if _, err := client.Debugger(t.Context(), "web"); !errors.Is(err, ErrInvalidResponse) {
		t.Errorf("got %v", err)
	}
}
