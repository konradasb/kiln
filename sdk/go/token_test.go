package kiln

import (
	"bufio"
	"crypto/tls"
	"crypto/x509"
	"errors"
	"fmt"
	"io"
	"log"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

const validToken = "hidden-1.a/b=="

// serveAsGateway starts a server that accepts clients without a certificate, and
// returns its address.
func (a *testAuthority) serveAsGateway(handler http.HandlerFunc) string {
	der, key := a.create(&x509.Certificate{IPAddresses: []net.IP{{127, 0, 0, 1}}}, a.certificate)
	server := httptest.NewUnstartedServer(handler)
	server.Config.ErrorLog = log.New(io.Discard, "", 0)
	server.TLS = &tls.Config{
		Certificates: []tls.Certificate{{Certificate: [][]byte{der}, PrivateKey: key}},
	}
	server.StartTLS()
	a.t.Cleanup(server.Close)
	return server.Listener.Addr().String()
}

// gatewayClient returns a client with a token for the path "/team" of a gateway,
// which passes all requests with the valid token to the handler.
func gatewayClient(t *testing.T, token string, handler http.HandlerFunc) *Client {
	t.Helper()
	authority := newTestAuthority(t)
	address := authority.serveAsGateway(func(w http.ResponseWriter, r *http.Request) {
		authorization := r.Header.Get("Authorization")
		if authorization != "Bearer "+validToken {
			// A careless server repeats the token.
			http.Error(w, authorization, http.StatusUnauthorized)
			return
		}
		if r.Host != r.Context().Value(http.LocalAddrContextKey).(net.Addr).String() {
			t.Errorf("got the host %s", r.Host)
		}
		http.StripPrefix("/team", handler).ServeHTTP(w, r)
	})
	client, err := NewRemoteClientWithToken("https://"+address+"/team/", TokenCredentials{
		Token: token + "\n", HostAuthority: authority.credentials(authority).HostAuthority,
	})
	if err != nil {
		t.Fatal(err)
	}
	return client
}

func TestAGatewayReceivesTheTokenAndThePath(t *testing.T) {
	client := gatewayClient(t, validToken, func(w http.ResponseWriter, r *http.Request) {
		switch r.URL.Path {
		case "/v1/vms/web/pause":
			io.WriteString(w, vmDocument("[]"))
		case "/v1/vms/moved":
			http.Redirect(w, r, "/team/v1/vms/web/pause", http.StatusTemporaryRedirect)
		default:
			http.Error(w, `{"message":"no VM"}`, http.StatusBadGateway)
		}
	})
	if vm, err := client.Pause(t.Context(), "web"); err != nil || vm.Name != "web" {
		t.Errorf("got %+v, %v", vm, err)
	}
	for name, want := range map[string]string{"moved": "status 307", "other": "status 502"} {
		_, err := client.VM(t.Context(), name)
		if !errors.Is(err, ErrInvalidResponse) || !strings.Contains(err.Error(), want) {
			t.Errorf("%s: got %v", name, err)
		}
	}
}

func TestUpgradedConnectionsCarryTheToken(t *testing.T) {
	client := gatewayClient(t, validToken, func(w http.ResponseWriter, r *http.Request) {
		conn, input, err := w.(http.Hijacker).Hijack()
		if err != nil {
			t.Error(err)
			return
		}
		defer conn.Close()
		fmt.Fprintf(conn, "HTTP/1.1 101 Switching Protocols\r\nConnection: upgrade\r\n"+
			"Upgrade: %s\r\n\r\n", r.Header.Get("Upgrade"))
		if r.URL.Path == "/v1/vms/web/vsock" {
			input.ReadString('\n')
			io.WriteString(conn, "connected\n")
		}
		line, _ := input.ReadString('\n')
		io.WriteString(conn, line)
	})
	console, err := client.Console(t.Context(), "web")
	if err != nil {
		t.Fatal(err)
	}
	defer console.Close()
	debugger, err := client.Debugger(t.Context(), "web")
	if err != nil {
		t.Fatal(err)
	}
	defer debugger.Close()
	program, err := client.DialGuest(t.Context(), "web", 80)
	if err != nil {
		t.Fatal(err)
	}
	defer program.Close()
	for _, conn := range []io.ReadWriter{console, debugger, program} {
		io.WriteString(conn, "hello\n")
		if line, err := bufio.NewReader(conn).ReadString('\n'); line != "hello\n" {
			t.Errorf("got %q, %v", line, err)
		}
	}
}

func TestASnapshotArrivesThroughAGateway(t *testing.T) {
	client := gatewayClient(t, validToken, func(w http.ResponseWriter, r *http.Request) {
		if r.Method == http.MethodGet {
			io.WriteString(w, vmDocument(`[{"id":"a","path":"/a","temporary_overlay":"/tmp"}]`))
			return
		}
		io.WriteString(w, validStream())
	})
	directory := filepath.Join(t.TempDir(), "snapshot")
	snapshot, err := client.Snapshot(t.Context(), "web", directory, ChangesSince("s1"))
	if err != nil || snapshot.ID != "s2" {
		t.Errorf("got %+v, %v", snapshot, err)
	}
}

func TestARefusedTokenIsNotRepeated(t *testing.T) {
	client := gatewayClient(t, "hidden-2", func(http.ResponseWriter, *http.Request) {
		t.Error("the request reached the VM")
	})
	_, err := client.VMs(t.Context())
	_, upgraded := client.Console(t.Context(), "web")
	for _, err := range []error{err, upgraded} {
		if !errors.Is(err, ErrAccessDenied) || strings.Contains(err.Error(), "hidden") {
			t.Error(err)
		}
	}
	credentials := TokenCredentials{Token: "hidden-2"}
	for _, format := range []string{"%v", "%+v", "%#v", "%s", "%q", "%d", "%x"} {
		// The token must not appear in any form, whatever is printed.
		text := fmt.Sprintf(format+format+format, client, *client, credentials)
		if strings.Contains(text, "hidden-2") || strings.Contains(text, "68696464656e") {
			t.Errorf("%s: %s", format, text)
		}
	}
}

func TestOnlyAVerifiedHostReceivesTheToken(t *testing.T) {
	authority, other := newTestAuthority(t), newTestAuthority(t)
	address := authority.serveAsGateway(func(http.ResponseWriter, *http.Request) {
		t.Error("the client sent a request")
	})
	for _, trusted := range []string{other.credentials(other).HostAuthority, ""} {
		client, err := NewRemoteClientWithToken(address, TokenCredentials{
			Token: validToken, HostAuthority: trusted,
		})
		if err != nil {
			t.Fatal(err)
		}
		if _, err := client.VMs(t.Context()); !errors.Is(err, ErrHostNotReached) {
			t.Error(err)
		}
	}
}

func TestAnInvalidTokenIsRefused(t *testing.T) {
	for _, token := range []string{"", "\n", "hidden b", "hidden\r\nHost: b", "hidden\u00e4"} {
		_, err := NewRemoteClientWithToken("a.b:1", TokenCredentials{Token: token})
		if err != errInvalidToken {
			t.Errorf("%q: got %v", token, err)
		}
	}
	empty := filepath.Join(t.TempDir(), "empty")
	if err := os.WriteFile(empty, nil, 0o600); err != nil {
		t.Fatal(err)
	}
	for _, authority := range []string{"/nothing", empty} {
		_, err := NewRemoteClientWithToken("a.b:1", TokenCredentials{
			Token: validToken, HostAuthority: authority,
		})
		if err == nil {
			t.Errorf("the authority %s was accepted", authority)
		}
	}
}

func TestAnAddressCanBeAURL(t *testing.T) {
	for text, want := range map[string]remoteAddress{
		"10.0.0.2:7443":      {"10.0.0.2:7443", "10.0.0.2", "10.0.0.2:7443", ""},
		"https://a.b":        {"a.b:443", "a.b", "a.b", ""},
		"https://a.b:443/":   {"a.b:443", "a.b", "a.b", ""},
		"https://a.b:8443/c": {"a.b:8443", "a.b", "a.b:8443", "/c"},
		"https://[::1]/c/d/": {"[::1]:443", "::1", "[::1]", "/c/d"},
		"https://[::1]:1":    {"[::1]:1", "::1", "[::1]:1", ""},
	} {
		if address, err := parseRemoteAddress(text); err != nil || address != want {
			t.Errorf("%s: got %+v, %v", text, address, err)
		}
	}
	for _, text := range []string{
		"a.b:1/c", "https://", "https:///a", "https://a.b:/", "https://a.b//", "https://a.b/c//d",
		"https://a.b/c/../d", "https://a.b/.", "https://a.b/%2e%2e", "https://a.b/c d",
		"https://a.b/c\r\nd: e", "https://a.b/c\n", "https://a b/", "http://127.0.0.1:80",
	} {
		if address, err := parseRemoteAddress(text); err == nil {
			t.Errorf("%q: got %+v", text, address)
		}
	}
	for _, text := range []string{
		"https://user:hidden@a.b/", "user:hidden@a.b:443", "https://a.b/?token=hidden",
		"https://a.b/#hidden",
	} {
		if _, err := parseRemoteAddress(text); err != errUnexpectedPart {
			t.Errorf("%s: got %v", text, err)
		}
	}
}
