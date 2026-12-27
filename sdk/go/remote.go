package kiln

import (
	"context"
	"crypto/tls"
	"crypto/x509"
	"fmt"
	"net"
	"os"
	"strconv"
	"time"
)

// keepAlive detects a host that disappeared without closing the connection,
// after two minutes.
var keepAlive = net.KeepAliveConfig{
	Enable: true, Idle: time.Minute, Interval: 10 * time.Second, Count: 6,
}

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

// remoteHost is a "kiln expose" on another host.
type remoteHost struct {
	address string
	config  *tls.Config
}

// NewRemoteClient returns a client of the VM that "kiln expose" serves at an
// address, such as "10.0.0.2:7443". It reads the credentials, but does not
// connect yet.
//
// All paths in requests are those of the host of the VM, except for the directory
// of [Client.Snapshot]. A TCP connection cannot carry open files, so [Client.Fork],
// [Client.RecordWorkingSet] and paths such as "/dev/fd/5" fail with
// [ErrNotPossibleRemotely].
//
// If the host refuses the certificate of the client, the first request fails with
// [ErrInterrupted].
func NewRemoteClient(address string, credentials Credentials) (*Client, error) {
	host, port, err := net.SplitHostPort(address)
	if err == nil {
		_, err = strconv.ParseUint(port, 10, 16)
	}
	if err != nil || host == "" {
		return nil, fmt.Errorf("kiln: %q is not an address such as 10.0.0.2:7443", address)
	}
	identity, err := tls.LoadX509KeyPair(credentials.Certificate, credentials.Key)
	if err != nil {
		return nil, fmt.Errorf("kiln: cannot use the certificate of the client: %w", err)
	}
	certificates, err := os.ReadFile(credentials.HostAuthority)
	if err != nil {
		return nil, fmt.Errorf("kiln: cannot read the authority: %w", err)
	}
	authorities := x509.NewCertPool()
	if !authorities.AppendCertsFromPEM(certificates) {
		return nil, fmt.Errorf("kiln: %s contains no certificate", credentials.HostAuthority)
	}
	return &Client{remote: &remoteHost{address: address, config: &tls.Config{
		Certificates: []tls.Certificate{identity},
		RootCAs:      authorities,
		ServerName:   host,
		NextProtos:   []string{"http/1.1"},
		MinVersion:   tls.VersionTLS13,
	}}}, nil
}

// dial opens a connection, and verifies the certificate of the host.
func (h *remoteHost) dial(ctx context.Context) (net.Conn, error) {
	// The dialer and the handshake would notice the deadline of the context before
	// the context itself does, and report an error of their own.
	attempt, cancel := context.WithCancel(context.WithoutCancel(ctx))
	defer cancel()
	defer context.AfterFunc(ctx, cancel)()
	dialer := net.Dialer{KeepAliveConfig: keepAlive}
	conn, err := dialer.DialContext(attempt, "tcp", h.address)
	if err != nil {
		return nil, h.notReached(err)
	}
	encrypted := tls.Client(conn, h.config)
	if err := encrypted.HandshakeContext(attempt); err != nil {
		conn.Close()
		return nil, h.notReached(err)
	}
	return encrypted, nil
}

// notReached returns the error for a connection that failed.
func (h *remoteHost) notReached(err error) error {
	return fmt.Errorf("%w: %s: %w [%w]", ErrNotConnected, h.address, err, ErrHostNotReached)
}
