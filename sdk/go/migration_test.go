package kiln

import (
	"errors"
	"io"
	"net"
	"net/http"
	"testing"
	"time"
)

const migrationSwitch = "HTTP/1.1 101 Switching Protocols\r\nConnection: upgrade\r\n" +
	"Upgrade: kiln-migration\r\n\r\n"

// migrationSource returns a fake process with a VM. It writes "state" to the
// connection of a migration, and then expects "done".
func migrationSource(t *testing.T) (*Client, func() []fakeRequest) {
	return fakeKiln(t, func(request fakeRequest) (int, string) {
		if len(request.files) == 1 {
			socket := request.files[0]
			io.WriteString(socket, "state")
			answer := make([]byte, 4)
			if _, err := io.ReadFull(socket, answer); err != nil || string(answer) != "done" {
				t.Errorf("got %q, %v", answer, err)
			}
		}
		return 200, vmDocument("[]")
	})
}

// receiveState handles the other end of the connection.
func receiveState(t *testing.T, conn io.ReadWriter) {
	state := make([]byte, 5)
	if _, err := io.ReadFull(conn, state); err != nil || string(state) != "state" {
		t.Errorf("got %q, %v", state, err)
	}
	io.WriteString(conn, "done")
}

func TestAMigrationConnectsTheProcesses(t *testing.T) {
	source, requests := migrationSource(t)
	var received fakeRequest
	destination := NewClient(serveConnections(t, func(conn *net.UnixConn) {
		received, _ = readFakeRequest(t, conn)
		io.WriteString(conn, migrationSwitch)
		receiveState(t, conn)
	}))
	vm, err := source.Migrate(t.Context(), "web", destination,
		WithOverrides(Overrides{Name: "web-2"}), WithMaxPause(50*time.Millisecond),
		WithCopiedOverlays("root", "data"))
	if err != nil || vm.Name != "web" {
		t.Fatalf("got %v, %v", vm, err)
	}
	if received.line != "POST /v1/migrations" || received.header.Get("Upgrade") != "kiln-migration" {
		t.Errorf("got %q, %v", received.line, received.header)
	}
	expectJSON(t, received.body, `{"overrides":{"name":"web-2"}}`)
	last := requests()[1]
	if last.line != "POST /v1/vms/web/migrations" {
		t.Errorf("got %q", last.line)
	}
	expectJSON(t, last.body, `{"connection":{"fd":0},"max_pause_ms":50,"copy_overlays":["root","data"]}`)
}

func TestAMigrationReachesAnotherHost(t *testing.T) {
	source, _ := migrationSource(t)
	destination := remoteClient(t, func(w http.ResponseWriter, _ *http.Request) {
		conn, _, err := w.(http.Hijacker).Hijack()
		if err != nil {
			t.Error(err)
			return
		}
		defer conn.Close()
		io.WriteString(conn, migrationSwitch)
		receiveState(t, conn)
	})
	if _, err := source.Migrate(t.Context(), "web", destination); err != nil {
		t.Fatal(err)
	}
	// The connection of a remote VM cannot carry the file.
	if _, err := destination.Migrate(t.Context(), "web", source); !errors.Is(err, errFilesNotSent) {
		t.Errorf("got %v", err)
	}
}

func TestADestinationWaitsForNoMissingVM(t *testing.T) {
	source, _ := fakeKiln(t, func(fakeRequest) (int, string) { return 404, notFound })
	destination, requests := fakeKiln(t, func(fakeRequest) (int, string) { return 500, "" })
	_, err := source.Migrate(t.Context(), "web", destination)
	if !errors.Is(err, ErrVMNotFound) || len(requests()) != 0 {
		t.Errorf("got %v, %v", err, requests())
	}
}
