package kiln

import (
	"context"
	"crypto/tls"
	"crypto/x509"
	"errors"
	"fmt"
	"io"
	"net"
	"os"
	"regexp"
	"strings"
	"time"
)

// keepAlive detects a host that disappeared without closing the connection,
// after two minutes.
var keepAlive = net.KeepAliveConfig{
	Enable: true, Idle: time.Minute, Interval: 10 * time.Second, Count: 6,
}

// accessToken matches a token of RFC 6750. Any other character could change the
// request.
var accessToken = regexp.MustCompile("^[A-Za-z0-9._~+/=-]+$")

// errInvalidToken is the error for a token that does not match. It must not
// contain the token.
var errInvalidToken = errors.New(
	"kiln: the access token is empty or contains a character that is not allowed in a token")

// errFilesNotSent is the error of a request with open files to a remote VM.
var errFilesNotSent = fmt.Errorf("kiln: a remote VM cannot receive open files: %w",
	ErrNotPossibleRemotely)

// Credentials are the PEM files of a client on another host. The document
// docs/remote-access.md in Kiln's repository describes how to create them.
type Credentials struct {
	// Certificate is the certificate chain of the client, starting with its own
	// certificate.
	Certificate string

	// Key is the private key of the client's certificate.
	Key string

	// HostAuthority contains the certificates of the authorities that sign host
	// certificates. The client trusts no other authority, not even those of the
	// operating system.
	HostAuthority string
}

// TokenCredentials are the credentials of a client for a gateway that identifies
// its clients by access tokens. Printed with the package fmt, they do not
// contain the token.
type TokenCredentials struct {
	// Token is the access token, which the client sends as a bearer token (RFC
	// 6750). White space at both ends is ignored, so the content of a file can be
	// used unchanged.
	Token string `json:"-"`

	// HostAuthority is the path of a PEM file with the certificates of the
	// authorities that sign the certificate of the gateway. The client then trusts
	// no other authority. If it is empty, the client trusts those of the operating
	// system.
	HostAuthority string
}

// Format prints the credentials without the token.
func (c TokenCredentials) Format(state fmt.State, _ rune) {
	fmt.Fprintf(state, "{Token:hidden HostAuthority:%s}", c.HostAuthority)
}

// remoteHost is a "kiln expose" or a gateway on another host.
type remoteHost struct {
	remoteAddress
	config *tls.Config

	// token is the access token, or nil if the client has a certificate. It is only
	// sent to this host. The package fmt prints a pointer to a string as an address,
	// and cannot call a method of a field that is not exported.
	token *string
}

// NewRemoteClient returns a client of the VM that "kiln expose" serves at an
// address, such as "10.0.0.2:7443". It reads the credentials, but does not
// connect yet.
//
// The address can also be a URL with a path, such as
// "https://gateway.example/team", if a gateway serves several VMs. The client
// then sends its requests to paths such as "/team/v1/vms". The default port of a
// URL is 443.
//
// All paths in requests are those of the host of the VM, except for the directory
// of [Client.Snapshot]. A TCP connection cannot carry open files. Requests that
// need them fail with [ErrNotPossibleRemotely]: [Client.Fork], [Client.Migrate],
// [Client.RecordWorkingSet], the addition of devices, the merge of disk layers,
// and paths such as "/dev/fd/5".
//
// If the host refuses the certificate of the client, the first request fails with
// [ErrInterrupted].
func NewRemoteClient(address string, credentials Credentials) (*Client, error) {
	parsed, err := parseRemoteAddress(address)
	if err != nil {
		return nil, err
	}
	identity, err := tls.LoadX509KeyPair(credentials.Certificate, credentials.Key)
	if err != nil {
		return nil, fmt.Errorf("kiln: cannot use the certificate of the client: %w", err)
	}
	authorities, err := readAuthorities(credentials.HostAuthority)
	if err != nil {
		return nil, err
	}
	config := parsed.tlsConfig(authorities)
	config.Certificates = []tls.Certificate{identity}
	return &Client{remote: &remoteHost{remoteAddress: parsed, config: config}}, nil
}

// NewRemoteClientWithToken returns a client of VMs behind a gateway that
// identifies its clients by access tokens. The address has the same forms as for
// [NewRemoteClient], and the same requests are possible.
//
// The client sends the token with each request, only to the host in the address
// and only over TLS. It never follows a redirection. If the gateway refuses the
// token, a request fails with [ErrAccessDenied]. A client keeps its token, so
// create another client for a new one.
func NewRemoteClientWithToken(address string, credentials TokenCredentials) (*Client, error) {
	parsed, err := parseRemoteAddress(address)
	if err != nil {
		return nil, err
	}
	token := strings.TrimSpace(credentials.Token)
	if !accessToken.MatchString(token) {
		return nil, errInvalidToken
	}
	// Without a list, the TLS package uses the authorities of the operating system.
	var authorities *x509.CertPool
	if credentials.HostAuthority != "" {
		if authorities, err = readAuthorities(credentials.HostAuthority); err != nil {
			return nil, err
		}
	}
	return &Client{remote: &remoteHost{
		remoteAddress: parsed, config: parsed.tlsConfig(authorities), token: &token,
	}}, nil
}

// readAuthorities reads the certificates of the authorities that sign host
// certificates.
func readAuthorities(path string) (*x509.CertPool, error) {
	certificates, err := os.ReadFile(path)
	if err != nil {
		return nil, fmt.Errorf("kiln: cannot read the authority: %w", err)
	}
	authorities := x509.NewCertPool()
	if !authorities.AppendCertsFromPEM(certificates) {
		return nil, fmt.Errorf("kiln: %s contains no certificate", path)
	}
	return authorities, nil
}

// dial opens a connection, and verifies the certificate of the host.
func (h *remoteHost) dial(ctx context.Context) (net.Conn, error) {
	// The dialer and the handshake would notice the deadline of the context before
	// the context itself does, and report an error of their own.
	attempt, cancel := context.WithCancel(context.WithoutCancel(ctx))
	defer cancel()
	defer context.AfterFunc(ctx, cancel)()
	dialer := net.Dialer{KeepAliveConfig: keepAlive}
	conn, err := dialer.DialContext(attempt, "tcp", h.hostAndPort)
	if err != nil {
		return nil, h.notReached(err)
	}
	encrypted := tls.Client(hostConn{conn.(*net.TCPConn)}, h.config)
	if err := encrypted.HandshakeContext(attempt); err != nil {
		conn.Close()
		return nil, h.notReached(err)
	}
	return encrypted, nil
}

// errCut is the error of a TLS connection that ended without the message of TLS
// for its end.
var errCut = errors.New("the connection was cut")

// hostConn is the TCP connection below a TLS connection. After the message of TLS
// for the end, the TLS package does not read from it any more. It treats [io.EOF]
// like this message, so a cut connection needs another error.
type hostConn struct {
	*net.TCPConn
}

// Read reads encrypted data.
func (c hostConn) Read(data []byte) (int, error) {
	count, err := c.TCPConn.Read(data)
	if err == io.EOF {
		err = errCut
	}
	return count, err
}

// notReached returns the error for a connection that failed.
func (h *remoteHost) notReached(err error) error {
	return fmt.Errorf("%w: %s: %w [%w]", ErrNotConnected, h.hostAndPort, err, ErrHostNotReached)
}
