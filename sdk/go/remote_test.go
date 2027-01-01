package kiln

import (
	"bytes"
	"context"
	"crypto"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"encoding/pem"
	"errors"
	"fmt"
	"hash/crc32"
	"io"
	"log"
	"math/big"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync/atomic"
	"syscall"
	"testing"
	"time"
)

// testAuthority signs certificates for tests.
type testAuthority struct {
	t           *testing.T
	certificate *x509.Certificate
	key         crypto.Signer
}

func newTestAuthority(t *testing.T) *testAuthority {
	a := &testAuthority{t: t}
	template := &x509.Certificate{IsCA: true, BasicConstraintsValid: true}
	der, key := a.create(template, nil)
	a.certificate, a.key = parsed(t, der), key
	return a
}

// create signs a certificate. Without a key, it creates one.
func (a *testAuthority) create(template *x509.Certificate, parent *x509.Certificate) (
	[]byte, crypto.Signer,
) {
	a.t.Helper()
	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		a.t.Fatal(err)
	}
	template.SerialNumber = big.NewInt(time.Now().UnixNano())
	template.NotBefore, template.NotAfter = time.Now().Add(-time.Hour), time.Now().Add(time.Hour)
	signer := a.key
	if parent == nil {
		parent, signer = template, key
	}
	der, err := x509.CreateCertificate(rand.Reader, template, parent, key.Public(), signer)
	if err != nil {
		a.t.Fatal(err)
	}
	return der, key
}

func parsed(t *testing.T, der []byte) *x509.Certificate {
	t.Helper()
	certificate, err := x509.ParseCertificate(der)
	if err != nil {
		t.Fatal(err)
	}
	return certificate
}

// credentials writes the credentials of a client that trusts an authority.
func (a *testAuthority) credentials(trusted *testAuthority) Credentials {
	a.t.Helper()
	der, key := a.create(&x509.Certificate{}, a.certificate)
	keyBytes, err := x509.MarshalPKCS8PrivateKey(key)
	if err != nil {
		a.t.Fatal(err)
	}
	directory := a.t.TempDir()
	write := func(name, kind string, content []byte) string {
		path := filepath.Join(directory, name)
		encoded := pem.EncodeToMemory(&pem.Block{Type: kind, Bytes: content})
		if err := os.WriteFile(path, encoded, 0o600); err != nil {
			a.t.Fatal(err)
		}
		return path
	}
	return Credentials{
		Certificate:   write("client.pem", "CERTIFICATE", der),
		Key:           write("client.key", "PRIVATE KEY", keyBytes),
		HostAuthority: write("authority.pem", "CERTIFICATE", trusted.certificate.Raw),
	}
}

// serveRemotely starts a host that requires certificates of this authority.
func (a *testAuthority) serveRemotely(handler http.HandlerFunc) string {
	der, key := a.create(&x509.Certificate{IPAddresses: []net.IP{{127, 0, 0, 1}}}, a.certificate)
	clients := x509.NewCertPool()
	clients.AddCert(a.certificate)
	server := httptest.NewUnstartedServer(handler)
	server.Config.ErrorLog = log.New(io.Discard, "", 0)
	server.TLS = &tls.Config{
		Certificates: []tls.Certificate{{Certificate: [][]byte{der}, PrivateKey: key}},
		ClientAuth:   tls.RequireAndVerifyClientCert, ClientCAs: clients,
	}
	server.StartTLS()
	a.t.Cleanup(server.Close)
	return server.Listener.Addr().String()
}

// remoteClient returns a client of a remote host with this handler.
func remoteClient(t *testing.T, handler http.HandlerFunc) *Client {
	t.Helper()
	authority := newTestAuthority(t)
	address := authority.serveRemotely(handler)
	client, err := NewRemoteClient(address, authority.credentials(authority))
	if err != nil {
		t.Fatal(err)
	}
	return client
}

func TestARemoteVMAnswers(t *testing.T) {
	client := remoteClient(t, func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/v1/vms/web/pause" {
			w.WriteHeader(404)
			io.WriteString(w, notFound)
			return
		}
		io.WriteString(w, vmDocument("[]"))
	})
	if vm, err := client.Pause(t.Context(), "web"); err != nil || vm.Name != "web" {
		t.Errorf("got %+v, %v", vm, err)
	}
	if _, err := client.VM(t.Context(), "other"); !errors.Is(err, ErrVMNotFound) {
		t.Error(err)
	}
	if client.Socket() != "" {
		t.Error(client.Socket())
	}
}

func TestARemoteRefusalArrivesAlthoughTheRequestWasNotRead(t *testing.T) {
	client := remoteClient(t, func(w http.ResponseWriter, _ *http.Request) {
		conn, _, err := w.(http.Hijacker).Hijack()
		if err != nil {
			t.Error(err)
			return
		}
		defer conn.Close()
		io.WriteString(conn, refusal)
	})
	// The response and the failed write arrive in any order.
	for range 500 {
		if _, err := client.Create(t.Context(), largeSpec()); !errors.Is(err, ErrRequestTooLarge) {
			t.Fatal(err)
		}
	}
}

func TestARemoteConsoleGoesBothWays(t *testing.T) {
	client := remoteClient(t, func(w http.ResponseWriter, _ *http.Request) {
		conn, input, err := w.(http.Hijacker).Hijack()
		if err != nil {
			t.Error(err)
			return
		}
		defer conn.Close()
		io.WriteString(conn, "HTTP/1.1 101 Switching Protocols\r\nConnection: upgrade\r\n"+
			"Upgrade: kiln-console\r\n\r\nlogin: ")
		line, _ := input.ReadString('\n')
		io.WriteString(conn, line)
	})
	console, err := client.Console(t.Context(), "web")
	if err != nil {
		t.Fatal(err)
	}
	defer console.Close()
	io.WriteString(console, "root\n")
	if output, err := io.ReadAll(console); err != nil || string(output) != "login: root\n" {
		t.Errorf("got %q, %v", output, err)
	}
}

func TestARemoteHostReceivesTheInputFromBeforeTheClose(t *testing.T) {
	const size = 4 << 20
	received := make(chan int64, 1)
	client := remoteClient(t, func(w http.ResponseWriter, _ *http.Request) {
		conn, input, err := w.(http.Hijacker).Hijack()
		if err != nil {
			t.Error(err)
			return
		}
		defer conn.Close()
		io.WriteString(conn, "HTTP/1.1 101 Switching Protocols\r\nConnection: upgrade\r\n"+
			"Upgrade: kiln-console\r\n\r\n")
		// All buffers are full until the end, because the host reads slowly.
		count := int64(0)
		for {
			piece, err := input.Read(make([]byte, 64<<10))
			count += int64(piece)
			if err != nil {
				break
			}
			// Nobody reads this output.
			io.WriteString(conn, "output")
			time.Sleep(100 * time.Microsecond)
		}
		received <- count
	})
	console, err := client.Console(t.Context(), "web")
	if err != nil {
		t.Fatal(err)
	}
	if _, err := console.Write(make([]byte, size)); err != nil {
		t.Error(err)
	}
	console.Close()
	if count := <-received; count != size {
		t.Errorf("the host received %d bytes", count)
	}
	if _, err := console.Read(make([]byte, 1)); err == nil {
		t.Error("the closed connection returned output")
	}
}

func TestProgramsInARemoteGuestAreReachable(t *testing.T) {
	answers := []string{"refused port-closed\n", "connected\n"}
	client := remoteClient(t, func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/v1/vms/web/vsock" || r.Header.Get("Upgrade") != "kiln-vsock" {
			t.Errorf("got %s with %v", r.URL.Path, r.Header)
		}
		conn, input, err := w.(http.Hijacker).Hijack()
		if err != nil {
			t.Error(err)
			return
		}
		defer conn.Close()
		io.WriteString(conn, "HTTP/1.1 101 Switching Protocols\r\nConnection: upgrade\r\n"+
			"Upgrade: kiln-vsock\r\n\r\n")
		if line, _ := input.ReadString('\n'); line != "connect 80\n" {
			t.Errorf("got %q", line)
		}
		answer := answers[0]
		answers = answers[1:]
		io.WriteString(conn, answer)
		if len(answers) == 0 {
			io.Copy(conn, input)
		}
	})
	conn, err := client.DialGuest(t.Context(), "web", 80)
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close()
	io.WriteString(conn, "hello")
	// The program in the guest sees the end of the data, and can still respond.
	if err := conn.(interface{ CloseWrite() error }).CloseWrite(); err != nil {
		t.Error(err)
	}
	if output, err := io.ReadAll(conn); err != nil || string(output) != "hello" {
		t.Errorf("got %q, %v", output, err)
	}
}

func TestBothEndsNeedTheRightAuthority(t *testing.T) {
	authority, other := newTestAuthority(t), newTestAuthority(t)
	address := authority.serveRemotely(func(w http.ResponseWriter, _ *http.Request) {
		io.WriteString(w, `{"vms":[]}`)
	})
	for name, test := range map[string]struct {
		credentials Credentials
		want        []error
	}{
		"both":           {authority.credentials(authority), nil},
		"another host":   {authority.credentials(other), []error{ErrNotConnected, ErrHostNotReached}},
		"another client": {other.credentials(authority), []error{ErrInterrupted}},
	} {
		client, err := NewRemoteClient(address, test.credentials)
		if err != nil {
			t.Fatal(err)
		}
		_, err = client.VMs(t.Context())
		if len(test.want) == 0 && err != nil {
			t.Errorf("%s: %v", name, err)
		}
		for _, want := range test.want {
			if !errors.Is(err, want) {
				t.Errorf("%s: got %v, want %v", name, err, want)
			}
		}
	}
}

func TestARemoteClientNeedsAnAddressAndCredentials(t *testing.T) {
	authority := newTestAuthority(t)
	valid := authority.credentials(authority)
	for _, address := range []string{"", "host", "host:", ":1", "host:65536", "::1:7443"} {
		if _, err := NewRemoteClient(address, valid); err == nil {
			t.Errorf("the address %q was accepted", address)
		}
	}
	for _, change := range []func(*Credentials){
		func(c *Credentials) { c.Certificate = "/nothing" },
		func(c *Credentials) { c.Key = c.Certificate },
		func(c *Credentials) { c.HostAuthority = c.Key },
	} {
		invalid := valid
		change(&invalid)
		if _, err := NewRemoteClient("[::1]:7443", invalid); err == nil {
			t.Errorf("the credentials %+v were accepted", invalid)
		}
	}
}

func TestASilentHostDoesNotExceedTheContext(t *testing.T) {
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer listener.Close()
	authority := newTestAuthority(t)
	client, err := NewRemoteClient(listener.Addr().String(), authority.credentials(authority))
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(t.Context(), 30*time.Millisecond)
	defer cancel()
	if _, err := client.VMs(ctx); err != context.DeadlineExceeded {
		t.Error(err)
	}
}

func TestOpenFilesAreNotSentToAnotherHost(t *testing.T) {
	client := remoteClient(t, func(http.ResponseWriter, *http.Request) {
		t.Error("the client sent a request")
	})
	_, created := client.Create(t.Context(), Spec{Boot: Boot{Kernel: "/dev/fd/0"}})
	_, forked := client.Fork(t.Context(), "web", nil)
	_, recorded := client.RecordWorkingSet(t.Context(), "web", "/nothing")
	for _, err := range []error{created, forked, recorded} {
		if !errors.Is(err, ErrNotPossibleRemotely) {
			t.Error(err)
		}
	}
}

// streamOf returns a stream of records, each followed by its data, and the last
// line of the stream.
func streamOf(records ...string) string {
	content := `{"kiln_snapshot_stream":1}` + "\n" + strings.Join(records, "")
	return content + fmt.Sprintf(`{"end":{"crc32":"%08x"}}`, crc32.ChecksumIEEE([]byte(content))) + "\n"
}

func fileRecord(name string, size int) string {
	return fmt.Sprintf(`{"file":{"name":"%s","bytes":%d}}`+"\n", name, size)
}

func dataRecord(position int, data string) string {
	return fmt.Sprintf(`{"data":{"position":%d,"bytes":%d}}`+"\n%s", position, len(data), data)
}

const streamedState = `{"kiln_snapshot":2,"id":"s2","parent":"s1","kiln":"1.0.0",` +
	`"architecture":"x86_64","created":"2026-12-23T01:02:03Z","memory_bytes":12288,` +
	`"page_bytes":4096,"changed_pages_crc32":"00000000","disks":[{"id":"a"}]}` + "\n{}\n"

func stateRecords(state string) string {
	return fileRecord("state", len(state)) + dataRecord(0, state)
}

// validStream is an incremental snapshot. Its memory file has a hole at both
// ends.
func validStream() string {
	return streamOf(
		stateRecords(streamedState),
		fileRecord("changed-pages", 1), dataRecord(0, "\x02"),
		fileRecord("memory", 12288), dataRecord(4096, strings.Repeat("m", 4096)),
		fileRecord("disk-a", 5), dataRecord(0, "di"), dataRecord(3, "k"),
	)
}

// snapshotHost returns a client of a host that sends this snapshot stream.
func snapshotHost(t *testing.T, stream string) *Client {
	return remoteClient(t, func(w http.ResponseWriter, r *http.Request) {
		if r.Method == http.MethodGet {
			io.WriteString(w, vmDocument(`[{"id":"a","path":"/a","temporary_overlay":"/tmp"}]`))
			return
		}
		body, _ := io.ReadAll(r.Body)
		expectJSON(t, string(body), `{"stream":{"parent":"s1","disks":["a"]}}`)
		io.WriteString(w, stream)
	})
}

func TestARemoteSnapshotIsStoredHere(t *testing.T) {
	client := snapshotHost(t, validStream())
	directory := filepath.Join(t.TempDir(), "snapshot")
	snapshot, err := client.Snapshot(t.Context(), "web", directory, ChangesSince("s1"))
	if err != nil {
		t.Fatal(err)
	}
	if snapshot.ID != "s2" || snapshot.Parent != "s1" || snapshot.MemorySize != 12*KiB ||
		snapshot.Created.Year() != 2026 || len(snapshot.Disks) != 1 {
		t.Errorf("got %+v", snapshot)
	}
	if names := directoryNames(t, directory); names != "changed-pages disk-a memory state" {
		t.Error(names)
	}
	gap := strings.Repeat("\x00", 4096)
	for name, want := range map[string]string{
		"state": streamedState, "changed-pages": "\x02", "disk-a": "di\x00k\x00",
		"memory": gap + strings.Repeat("m", 4096) + gap,
	} {
		if content, err := os.ReadFile(filepath.Join(directory, name)); string(content) != want {
			t.Errorf("%s has %d bytes, %v", name, len(content), err)
		}
	}
}

func TestARemoteStreamIsCopied(t *testing.T) {
	client := snapshotHost(t, validStream())
	path := filepath.Join(t.TempDir(), "stream")
	output, err := os.Create(path)
	if err != nil {
		t.Fatal(err)
	}
	defer output.Close()
	snapshot, err := client.StreamSnapshot(t.Context(), "web", output, ChangesSince("s1"))
	if err != nil || snapshot.ID != "s2" {
		t.Errorf("got %+v, %v", snapshot, err)
	}
	if content, _ := os.ReadFile(path); string(content) != validStream() {
		t.Errorf("got %d bytes", len(content))
	}
	unwritable, err := os.Open(path)
	if err != nil {
		t.Fatal(err)
	}
	defer unwritable.Close()
	_, err = client.StreamSnapshot(t.Context(), "web", unwritable, ChangesSince("s1"))
	if !errors.Is(err, os.ErrPermission) && !strings.Contains(fmt.Sprint(err), "bad file") {
		t.Error(err)
	}
}

func TestAStalledReaderDoesNotExceedTheContext(t *testing.T) {
	client := snapshotHost(t, streamOf(stateRecords(streamedState),
		fileRecord("changed-pages", 1<<20), dataRecord(0, strings.Repeat("c", 1<<20))))
	for _, isBlocking := range []bool{false, true} {
		reader, writer, err := os.Pipe()
		if err != nil {
			t.Fatal(err)
		}
		defer reader.Close()
		defer writer.Close()
		if isBlocking {
			// A write to such a file has no deadline, as for os.Stdout.
			if err := syscall.SetNonblock(int(writer.Fd()), false); err != nil {
				t.Fatal(err)
			}
		}
		ctx, cancel := context.WithTimeout(t.Context(), 100*time.Millisecond)
		defer cancel()
		ended := make(chan error, 1)
		go func() {
			_, err := client.StreamSnapshot(ctx, "web", writer, ChangesSince("s1"))
			ended <- err
		}()
		select {
		case err := <-ended:
			if err != context.DeadlineExceeded {
				t.Error(err)
			}
		case <-time.After(5 * time.Second):
			t.Errorf("the request did not end, blocking: %v", isBlocking)
		}
	}
}

func TestNothingIsLeftOfADamagedStream(t *testing.T) {
	valid := validStream()
	state := stateRecords(streamedState)
	pages := fileRecord("changed-pages", 1)
	memory := fileRecord("memory", 12288)
	padding := strings.Repeat(" ", 4096) + "{"
	outside := strings.ReplaceAll(streamedState, `"id":"a"`, `"id":"/../a"`)
	parent := t.TempDir()
	for name, test := range map[string]struct {
		stream string
		want   error
	}{
		"nothing":           {"", ErrInterrupted},
		"no stream":         {"hello\n", ErrInvalidResponse},
		"newer format":      {`{"kiln_snapshot_stream":2}` + "\n", ErrInvalidResponse},
		"endless line":      {strings.Repeat("x", 100_000), ErrInvalidResponse},
		"cut in a line":     {valid[:len(valid)-3], ErrInterrupted},
		"cut in data":       {valid[:len(valid)-60], ErrInterrupted},
		"changed byte":      {strings.Replace(valid, "mmm", "mnm", 1), ErrInvalidResponse},
		"unknown record":    {streamOf(state, `{"other":1}`+"\n"), ErrInvalidResponse},
		"no state":          {streamOf(memory), ErrInvalidResponse},
		"gap in the state":  {streamOf(fileRecord("state", 9), dataRecord(1, "x")), ErrInvalidResponse},
		"missing file":      {streamOf(state, pages, memory), ErrInvalidResponse},
		"wrong order":       {streamOf(state, memory), ErrInvalidResponse},
		"wrong length":      {streamOf(state, pages, fileRecord("memory", 1)), ErrInvalidResponse},
		"data past the end": {streamOf(state, pages, dataRecord(0, "xx")), ErrInvalidResponse},
		"data twice": {
			streamOf(state, pages, dataRecord(0, "x"), dataRecord(0, "x")), ErrInvalidResponse,
		},
		"long header": {
			streamOf(stateRecords(strings.Replace(streamedState, "{", padding, 1)),
				pages, memory, fileRecord("disk-a", 5)), ErrInvalidResponse,
		},
		"disk twice": {
			streamOf(stateRecords(strings.ReplaceAll(streamedState, `{"id":"a"}`, `{"id":"a"},{"id":"a"}`)),
				pages, memory), ErrInvalidResponse,
		},
		"path as a disk": {
			streamOf(stateRecords(outside), pages, memory, fileRecord("disk-/../a", 0)),
			ErrInvalidResponse,
		},
	} {
		_, err := receiveSnapshot(strings.NewReader(test.stream), filepath.Join(parent, "snapshot"))
		if !errors.Is(err, test.want) {
			t.Errorf("%s: got %v, want %v", name, err, test.want)
		}
		if names := directoryNames(t, parent); names != "" {
			t.Errorf("%s: %s was not removed", name, names)
		}
	}
}

func FuzzSnapshotStream(f *testing.F) {
	f.Add([]byte(validStream()))
	f.Fuzz(func(t *testing.T, stream []byte) {
		opened, err := openSnapshotStream(bytes.NewReader(stream))
		if err == nil {
			_ = opened.readFiles(discardingSink{})
		}
	})
}

func TestTheEventsOfARemoteVMEndOnlyWithTheVM(t *testing.T) {
	t.Parallel()
	// The server first ends the stream, then cuts it, and finally closes each
	// connection without a response, like a gateway for a VM without a process.
	var count atomic.Int32
	client := remoteClient(t, func(w http.ResponseWriter, _ *http.Request) {
		conn, _, err := http.NewResponseController(w).Hijack()
		if err != nil {
			t.Error(err)
			return
		}
		attempt := count.Add(1)
		if attempt <= 2 {
			io.WriteString(conn, "HTTP/1.1 200 X\r\nConnection: close\r\n\r\n"+
				startedEvent(int(attempt)))
		}
		if attempt == 2 {
			// This omits the message of TLS for the end.
			conn = conn.(*tls.Conn).NetConn()
		}
		conn.Close()
	})
	ids, err := follow(t.Context(), client, 0)
	if err != nil || !slices.Equal(ids, []uint64{1, 2}) || count.Load() != 7 {
		t.Error(ids, count.Load(), err)
	}
}
