package kiln

import (
	"bufio"
	"bytes"
	"encoding/json"
	"io"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"syscall"
	"testing"
	"time"
)

// scratch returns a directory with a path that is short enough for sockets.
func scratch(t *testing.T) string {
	t.Helper()
	directory, err := os.MkdirTemp("", "kiln")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { os.RemoveAll(directory) })
	return directory
}

// serveConnections calls handle with each connection to a new socket, in
// sequence, and returns the path of the socket.
func serveConnections(t *testing.T, handle func(*net.UnixConn)) string {
	t.Helper()
	socket := filepath.Join(scratch(t), "socket")
	listener, err := net.ListenUnix("unix", &net.UnixAddr{Name: socket, Net: "unix"})
	if err != nil {
		t.Fatal(err)
	}
	done := make(chan struct{})
	go func() {
		defer close(done)
		for {
			conn, err := listener.AcceptUnix()
			if err != nil {
				return
			}
			conn.SetDeadline(time.Now().Add(10 * time.Second))
			handle(conn)
			conn.Close()
		}
	}()
	t.Cleanup(func() {
		listener.Close()
		<-done
	})
	return socket
}

// fakeRequest is a request that a fake Kiln process received.
type fakeRequest struct {
	line   string
	header http.Header
	body   string
	files  []*os.File
}

// fakeKiln answers requests with the status and body that respond returns. It
// returns a client, and the requests so far.
func fakeKiln(
	t *testing.T, respond func(fakeRequest) (int, string),
) (*Client, func() []fakeRequest) {
	t.Helper()
	requests := make(chan []fakeRequest, 1)
	requests <- nil
	socket := serveConnections(t, func(conn *net.UnixConn) {
		request, ok := readFakeRequest(t, conn)
		if !ok {
			return
		}
		requests <- append(<-requests, request)
		status, body := respond(request)
		if status != 0 {
			writeAnswer(conn, status, body)
		}
	})
	return NewClient(socket), func() []fakeRequest {
		all := <-requests
		requests <- all
		return all
	}
}

// writeAnswer answers a request.
func writeAnswer(conn net.Conn, status int, body string) {
	answer := http.Response{
		StatusCode: status, ProtoMajor: 1, ProtoMinor: 1,
		ContentLength: int64(len(body)), Body: io.NopCloser(strings.NewReader(body)),
	}
	_ = answer.Write(conn)
}

// largeSpec returns a spec that does not fit into the buffers of a connection.
func largeSpec() Spec {
	return Spec{Name: "web", Boot: Boot{Kernel: strings.Repeat("a", 2<<20)}}
}

// refusal is the response of Kiln to a request that is too large.
const refusal = "HTTP/1.1 413 X\r\nContent-Length: 48\r\n\r\n" +
	`{"code":"KILN-E0704","detail":"No","status":413}`

func readFakeRequest(t *testing.T, conn *net.UnixConn) (fakeRequest, bool) {
	content, control := make([]byte, 64<<10), make([]byte, 4<<10)
	size, controlSize, _, _, err := conn.ReadMsgUnix(content, control)
	if err != nil || size == 0 {
		return fakeRequest{}, false
	}
	var request fakeRequest
	messages, err := syscall.ParseSocketControlMessage(control[:controlSize])
	if err != nil {
		t.Error(err)
	}
	for _, message := range messages {
		descriptors, err := syscall.ParseUnixRights(&message)
		if err != nil {
			t.Error(err)
		}
		for _, descriptor := range descriptors {
			file := os.NewFile(uintptr(descriptor), "passed file")
			t.Cleanup(func() { file.Close() })
			request.files = append(request.files, file)
		}
	}
	source := io.MultiReader(bytes.NewReader(content[:size]), conn)
	message, err := http.ReadRequest(bufio.NewReader(source))
	if err != nil {
		t.Error(err)
		return fakeRequest{}, false
	}
	body, err := io.ReadAll(message.Body)
	if err != nil {
		t.Error(err)
	}
	request.line = message.Method + " " + message.RequestURI
	request.header, request.body = message.Header, string(body)
	return request, true
}

// vmDocument is a VM with these disks, as Kiln describes it.
func vmDocument(disks string) string {
	return `{"name":"web","state":"running","process":{"id":7},"new":1,"spec":{"name":"web",` +
		`"memory":{"size":"128MiB"},"disks":` + disks + `}}`
}

// overlayHeader returns the header of an empty overlay for a disk of one page, in a
// version of the format.
func overlayHeader(version byte) []byte {
	header := make([]byte, 4096)
	copy(header, "KILN-OVL")
	header[8] = version
	header[16] = 8
	copy(header[24:40], bytes.Repeat([]byte{7}, 16))
	if version == 2 {
		// The data begins at 1 MiB, and the base has the size of the disk.
		header[58], header[64] = 0x10, 8
	}
	return header
}

// createOverlay creates an empty overlay, as the process of a VM does.
func createOverlay(t *testing.T, path string) {
	t.Helper()
	if err := os.WriteFile(path, overlayHeader(2), 0o600); err != nil {
		t.Fatal(err)
	}
}

// fakeAgent simulates the guest end of a vsock and its agent.
func fakeAgent(t *testing.T, converse func(fakeGuest)) *Agent {
	t.Helper()
	return NewAgent(serveConnections(t, func(conn *net.UnixConn) {
		if line, err := readShortLine(conn); err != nil || line != "connect 1023" {
			t.Errorf("the client asked for %q: %v", line, err)
		}
		io.WriteString(conn, "connected\n")
		converse(fakeGuest{t, conn})
	}))
}

// fakeGuest is the agent's end of a connection.
type fakeGuest struct {
	t    *testing.T
	conn net.Conn
}

// expect reads the next message, and compares it.
func (g fakeGuest) expect(kind messageKind, content string) {
	g.t.Helper()
	gotKind, got, err := readMessage(g.conn)
	if err != nil || gotKind != kind || string(got) != content {
		g.t.Errorf("got message %d %q (%v), want %d %q", gotKind, got, err, kind, content)
	}
}

func (g fakeGuest) say(kind messageKind, content string) {
	g.t.Helper()
	if err := writeMessage(g.conn, kind, []byte(content)); err != nil {
		g.t.Error(err)
	}
}

// expectJSON compares documents, regardless of the order of their fields.
func expectJSON(t *testing.T, got, want string) {
	t.Helper()
	normal := func(text string) string {
		var document any
		if err := json.Unmarshal([]byte(text), &document); err != nil {
			t.Fatalf("%s: %v", strconv.Quote(text), err)
		}
		bytes, _ := json.MarshalIndent(document, "", " ")
		return string(bytes)
	}
	if normal(got) != normal(want) {
		t.Errorf("got %s\nwant %s", normal(got), normal(want))
	}
}
