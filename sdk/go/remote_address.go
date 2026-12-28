package kiln

import (
	"crypto/tls"
	"crypto/x509"
	"errors"
	"fmt"
	"net"
	"regexp"
	"slices"
	"strconv"
	"strings"
)

// urlScheme is the start of a URL. An access token must not cross a network
// without TLS, so there is no other scheme.
const urlScheme = "https://"

// defaultPort is the default port of a URL.
const defaultPort = "443"

// basePath matches the path of a URL, without the slash at its end. It has only
// characters with the same meaning for every server, so none of them is encoded.
var basePath = regexp.MustCompile("^(/[A-Za-z0-9._~-]+)*$")

// errUnexpectedPart is the error for an address that could contain a secret. It
// must not contain the address.
var errUnexpectedPart = errors.New(
	"kiln: the address of a remote VM must not contain a user name, a query or a fragment")

// remoteAddress is the address of a remote API. "kiln expose" serves one VM at a
// host and a port. A gateway serves many VMs at one host, and distinguishes them
// by the path before that of the API.
type remoteAddress struct {
	// hostAndPort is where to connect to.
	hostAndPort string

	// host is the name or the IP address that the certificate must contain.
	host string

	// hostHeader is the value of the header "Host", without the default port.
	hostHeader string

	// basePath is the path before that of the API. It is empty or starts with a
	// slash, and never ends with one.
	basePath string
}

// parseRemoteAddress parses a host with a port, such as "10.0.0.2:7443", or a
// URL, such as "https://gateway.example/team".
func parseRemoteAddress(address string) (remoteAddress, error) {
	if strings.ContainsAny(address, "@?#") {
		return remoteAddress{}, errUnexpectedPart
	}
	invalid := fmt.Errorf("kiln: %q is neither an address such as 10.0.0.2:7443 "+
		"nor a URL such as https://gateway.example/team", address)
	hostAndPort, path := address, ""
	if rest, isURL := strings.CutPrefix(address, urlScheme); isURL {
		hostAndPort, path = rest, ""
		if start := strings.IndexByte(rest, '/'); start >= 0 {
			hostAndPort, path = rest[:start], strings.TrimSuffix(rest[start:], "/")
		}
		if !strings.Contains(hostAndPort[strings.LastIndexByte(hostAndPort, ']')+1:], ":") {
			hostAndPort += ":" + defaultPort
		}
	}
	segments := strings.Split(path, "/")
	if !basePath.MatchString(path) || slices.Contains(segments, ".") ||
		slices.Contains(segments, "..") {
		return remoteAddress{}, invalid
	}
	host, port, err := net.SplitHostPort(hostAndPort)
	if err == nil {
		_, err = strconv.ParseUint(port, 10, 16)
	}
	if err != nil || !isHost(host) {
		return remoteAddress{}, invalid
	}
	hostHeader := hostAndPort
	if port == defaultPort {
		hostHeader = strings.TrimSuffix(hostAndPort, ":"+defaultPort)
	}
	return remoteAddress{
		hostAndPort: hostAndPort, host: host, hostHeader: hostHeader, basePath: path,
	}, nil
}

// isHost returns whether a text can be a host name or an IP address.
func isHost(host string) bool {
	return host != "" && !strings.ContainsFunc(host, func(char rune) bool {
		return char <= ' ' || char > '~' || char == '/'
	})
}

// tlsConfig returns the TLS configuration for connections to this address.
func (a remoteAddress) tlsConfig(authorities *x509.CertPool) *tls.Config {
	return &tls.Config{
		RootCAs:    authorities,
		ServerName: a.host,
		NextProtos: []string{"http/1.1"},
		MinVersion: tls.VersionTLS13,
	}
}
