package kiln

import (
	"bytes"
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/url"
	"os"
	"slices"
	"syscall"
	"time"
)

const (
	// maxResponseSize is the maximum size of a response. A guest may have
	// compromised the process that sends it.
	maxResponseSize = 16 << 20

	// maxHeaderSize is the maximum size of the response headers.
	maxHeaderSize = 64 << 10

	// busyInterval is the delay before another attempt to connect to a busy
	// socket.
	busyInterval = time.Millisecond

	// maxPassedFiles is the maximum number of open files in a request.
	maxPassedFiles = 253
)

// passedFile is the position of an open file in a request.
type passedFile struct {
	Position int `json:"fd"`
}

// passedFiles contains the open files of a request.
type passedFiles []*os.File

// add adds a file, and returns the reference to it.
func (f *passedFiles) add(file *os.File) passedFile {
	*f = append(*f, file)
	return passedFile{Position: len(*f) - 1}
}

// addOptional adds a file unless it is nil.
func (f *passedFiles) addOptional(file *os.File) *passedFile {
	if file == nil {
		return nil
	}
	passed := f.add(file)
	return &passed
}

// request is a request to Kiln.
type request struct {
	method string
	path   string
	header http.Header
	body   any
	files  passedFiles

	// descriptors contains more open files, which are sent before the others.
	descriptors []int

	// connected is called with the connection of the request, if it is not nil.
	connected func(net.Conn)
}

// vmPath returns the URL path of a VM or a part of it. Names and IDs are
// untrusted, and must not become more than one segment of the path.
func vmPath(name string, rest ...string) string {
	path := "/v1/vms/" + url.PathEscape(name)
	for _, part := range rest {
		path += "/" + url.PathEscape(part)
	}
	return path
}

// do sends a request, and parses the response into a T.
func do[T any](ctx context.Context, c *Client, r request) (*T, error) {
	response, err := c.send(ctx, r)
	if err != nil {
		return nil, err
	}
	defer response.Body.Close()
	answer := new(T)
	if err := readJSON(ctx, response, answer); err != nil {
		return nil, err
	}
	return answer, nil
}

// checkFileCount fails if this number of open files does not fit into a request.
// The number can come from the process of a VM, so it is checked before the files
// are created.
func checkFileCount(count int) error {
	if count > maxPassedFiles {
		return fmt.Errorf("the request has %d files, and no more than %d fit into one", count, maxPassedFiles)
	}
	return nil
}

// send sends a request over its own connection, and returns the response. An
// error response becomes an error.
//
// A new connection takes some microseconds. A reused connection could have been
// closed in the meantime, and it would be unknown whether the request can be
// repeated.
func (c *Client) send(ctx context.Context, r request) (*http.Response, error) {
	if err := checkFileCount(len(r.descriptors) + len(r.files)); err != nil {
		return nil, fmt.Errorf("kiln: %w", err)
	}
	if c.remote != nil && len(r.descriptors)+len(r.files) > 0 {
		return nil, errFilesNotSent
	}
	var body io.Reader = http.NoBody
	if r.body != nil {
		document, err := json.Marshal(r.body)
		if err != nil {
			return nil, fmt.Errorf("kiln: the request cannot be sent: %w", err)
		}
		body = bytes.NewReader(document)
	}
	// The connection comes from the client, so this host is only a placeholder.
	target := "http://kiln" + r.path
	if c.remote != nil {
		target = "http://kiln" + c.remote.basePath + r.path
	}
	message, err := http.NewRequestWithContext(ctx, r.method, target, body)
	if err != nil {
		return nil, fmt.Errorf("kiln: the request cannot be sent: %w", err)
	}
	if r.header != nil {
		message.Header = r.header
	}
	message.Header.Set("Content-Type", "application/json")
	if c.traceParent != "" {
		message.Header.Set("Traceparent", c.traceParent)
	}
	if c.remote != nil {
		message.Host = c.remote.hostHeader
		if c.remote.token != nil {
			message.Header.Set("Authorization", "Bearer "+*c.remote.token)
		}
	}

	transport := http.Transport{
		DialContext: func(ctx context.Context, _, _ string) (net.Conn, error) {
			conn, err := c.dial(ctx, r)
			if err == nil && r.connected != nil {
				r.connected(conn)
			}
			if err != nil {
				return nil, err
			}
			return requestConn{conn}, nil
		},
		DisableKeepAlives:      true,
		DisableCompression:     true,
		MaxResponseHeaderBytes: maxHeaderSize,
	}
	response, err := transport.RoundTrip(message)
	switch {
	case ctx.Err() != nil:
		if err == nil {
			response.Body.Close()
		}
		return nil, context.Cause(ctx)
	case errors.Is(err, ErrNotConnected):
		return nil, err
	case err != nil:
		return nil, fmt.Errorf("%w: %w", ErrInterrupted, err)
	case response.StatusCode == http.StatusSwitchingProtocols && r.header.Get("Upgrade") == "":
		// Reads of such a connection would not end with the context.
		response.Body.Close()
		return nil, fmt.Errorf("%w: an unexpected change of the protocol", ErrInvalidResponse)
	case response.StatusCode < 300:
		return response, nil
	}
	defer response.Body.Close()
	return nil, errorIn(ctx, response)
}

// errorIn returns the error in the response to a request that failed.
func errorIn(ctx context.Context, response *http.Response) error {
	// Only a gateway sends this status. Its text is not in the error, because it
	// could repeat the access token.
	if response.StatusCode == http.StatusUnauthorized {
		return fmt.Errorf("kiln: the server refused the access token or the certificate of "+
			"this client: %w", ErrAccessDenied)
	}
	body, err := readBody(ctx, response)
	if err != nil {
		return err
	}
	problem := new(Error)
	if json.Unmarshal(body, problem) != nil || problem.Code == "" {
		// A gateway that cannot reach the VM may send a page for a browser.
		return fmt.Errorf("%w: HTTP status %d without a Kiln error", ErrInvalidResponse,
			response.StatusCode)
	}
	return problem
}

// dial opens the connection for a request.
func (c *Client) dial(ctx context.Context, r request) (net.Conn, error) {
	if c.remote != nil {
		return c.remote.dial(ctx)
	}
	conn, err := dialUnix(ctx, c.socket)
	if err != nil {
		return nil, err
	}
	return &fileConn{UnixConn: conn, files: r.files, descriptors: r.descriptors}, nil
}

// upgradedConn is a connection that has switched from HTTP to another protocol.
type upgradedConn struct {
	net.Conn

	// body reads what follows the response, including the bytes that arrived with
	// it.
	body io.ReadWriteCloser
}

// Read reads data of the other protocol.
func (c *upgradedConn) Read(data []byte) (int, error) { return c.body.Read(data) }

// Close closes the connection.
func (c *upgradedConn) Close() error { return c.body.Close() }

// CloseWrite closes the writing side. The peer can still send data.
func (c *upgradedConn) CloseWrite() error {
	return c.Conn.(interface{ CloseWrite() error }).CloseWrite()
}

// upgrade switches a new connection to another protocol with a request, whose
// default method is GET. The context applies only until upgrade returns.
func (c *Client) upgrade(ctx context.Context, r request, protocol string) (net.Conn, error) {
	var conn net.Conn
	r.method = cmp.Or(r.method, http.MethodGet)
	r.header = http.Header{"Connection": {"Upgrade"}, "Upgrade": {protocol}}
	r.connected = func(opened net.Conn) { conn = opened }
	response, err := c.send(ctx, r)
	if err != nil {
		return nil, err
	}
	body, isConnection := response.Body.(io.ReadWriteCloser)
	if response.StatusCode != http.StatusSwitchingProtocols || !isConnection {
		response.Body.Close()
		return nil, ErrInvalidResponse
	}
	return &upgradedConn{Conn: conn, body: body}, nil
}

// dialUnix connects to a Unix socket.
func dialUnix(ctx context.Context, socket string) (*net.UnixConn, error) {
	for {
		conn, err := new(net.Dialer).DialContext(ctx, "unix", socket)
		switch {
		case err == nil:
			return conn.(*net.UnixConn), nil
		case errors.Is(err, context.DeadlineExceeded):
			// The dialer uses the deadline of the context, and can detect it first.
			<-ctx.Done()
		case errors.Is(err, syscall.EAGAIN):
			// The process serves many other clients. Linux blocks in connect only for a
			// blocking socket, which Go does not use.
			select {
			case <-ctx.Done():
			case <-time.After(busyInterval):
			}
		case ctx.Err() == nil:
			return nil, fmt.Errorf("%w: %w", ErrNotConnected, err)
		}
		if ctx.Err() != nil {
			return nil, context.Cause(ctx)
		}
	}
}

// readJSON parses the document in a response. It ignores unknown fields of
// newer versions of Kiln.
func readJSON(ctx context.Context, response *http.Response, document any) error {
	body, err := readBody(ctx, response)
	if err != nil {
		return err
	}
	if err := json.Unmarshal(body, document); err != nil {
		return fmt.Errorf("%w: %w", ErrInvalidResponse, err)
	}
	return nil
}

// readBody reads the whole body of a response.
func readBody(ctx context.Context, response *http.Response) ([]byte, error) {
	body, err := io.ReadAll(io.LimitReader(response.Body, maxResponseSize+1))
	switch {
	case ctx.Err() != nil:
		return nil, context.Cause(ctx)
	case err != nil:
		return nil, fmt.Errorf("%w: %w", ErrInterrupted, err)
	case len(body) > maxResponseSize:
		return nil, fmt.Errorf("%w: the size exceeds %d bytes", ErrInvalidResponse, maxResponseSize)
	}
	return body, nil
}

// requestConn is a connection for a request, which Kiln can answer before it has
// read all of it. Kiln then closes the connection, so the rest of the request
// cannot be sent. After such an error, an HTTP client would discard the response.
type requestConn struct {
	net.Conn
}

// Write sends a part of the request. If Kiln has closed the connection, the
// result is only visible in the next read, which fails without a response.
func (c requestConn) Write(data []byte) (int, error) {
	sent, err := c.Conn.Write(data)
	if isEndedByPeer(err) {
		return len(data), nil
	}
	return sent, err
}

// isEndedByPeer returns whether a write failed because the peer has closed the
// connection. The last data of the peer can then still be read. macOS has all
// three errors.
func isEndedByPeer(err error) bool {
	return errors.Is(err, syscall.EPIPE) || errors.Is(err, syscall.ECONNRESET) ||
		errors.Is(err, syscall.ENOTCONN)
}

// fileConn is a connection that sends open files with its first bytes.
type fileConn struct {
	*net.UnixConn
	files       []*os.File
	descriptors []int
}

// Write sends bytes, together with the files if they have not been sent yet.
func (c *fileConn) Write(data []byte) (int, error) {
	if len(c.files)+len(c.descriptors) == 0 {
		return c.UnixConn.Write(data)
	}
	files, descriptors := c.files, c.descriptors
	c.files, c.descriptors = nil, nil
	var sent int
	err := withDescriptors(files, slices.Clip(descriptors), func(descriptors []int) error {
		var err error
		sent, _, err = c.WriteMsgUnix(data, syscall.UnixRights(descriptors...), nil)
		return err
	})
	// Kiln may have responded and closed the connection after the last byte, so
	// that even an empty write would fail.
	if err != nil || sent == len(data) {
		return sent, err
	}
	rest, err := c.UnixConn.Write(data[sent:])
	return sent + rest, err
}

// withDescriptors calls use with the descriptors of all files, which stay open
// during the call. In contrast, [os.File.Fd] would make the files blocking.
func withDescriptors(files []*os.File, open []int, use func([]int) error) error {
	if len(files) == 0 {
		return use(open)
	}
	raw, err := files[0].SyscallConn()
	if err != nil {
		return err
	}
	var used error
	err = raw.Control(func(descriptor uintptr) {
		used = withDescriptors(files[1:], append(open, int(descriptor)), use)
	})
	return errors.Join(err, used)
}
