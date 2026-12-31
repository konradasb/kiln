package kiln

import (
	"cmp"
	"context"
	"crypto/tls"
	"errors"
	"io"
	"net"
	"net/http"
	"sync"
	"sync/atomic"
	"time"
)

// upgradedConn is a connection that has switched from HTTP to another protocol.
type upgradedConn struct {
	net.Conn

	// body reads what follows the response, including the bytes that arrived with
	// it.
	body io.ReadWriteCloser

	// reading and writing are held during the calls with these names.
	reading, writing sync.Mutex

	// isClosed reports whether the user has closed the connection.
	isClosed atomic.Bool
}

// Read reads data of the other protocol.
func (c *upgradedConn) Read(data []byte) (int, error) {
	c.reading.Lock()
	defer c.reading.Unlock()
	if c.isClosed.Load() {
		return 0, net.ErrClosed
	}
	count, err := c.body.Read(data)
	if err != nil && c.isClosed.Load() {
		err = net.ErrClosed
	}
	return count, err
}

// Write writes data of the other protocol.
func (c *upgradedConn) Write(data []byte) (int, error) {
	c.writing.Lock()
	defer c.writing.Unlock()
	return c.Conn.Write(data)
}

// Close closes the connection. A remote host still receives all data from
// before, unless a Write is in progress.
func (c *upgradedConn) Close() error {
	encrypted, isRemote := c.Conn.(*tls.Conn)
	if !isRemote || !c.writing.TryLock() {
		c.isClosed.Store(true)
		return c.body.Close()
	}
	defer c.writing.Unlock()
	if c.isClosed.Swap(true) {
		return net.ErrClosed
	}
	// This ends a Read that is in progress.
	err := c.SetReadDeadline(time.Now())
	if err == nil {
		err = encrypted.CloseWrite()
	}
	if err == nil {
		err = encrypted.NetConn().(*net.TCPConn).CloseWrite()
	}
	if err != nil {
		return errors.Join(err, c.body.Close())
	}
	go c.discardOutput(encrypted.NetConn())
	return nil
}

// discardOutput waits until the host closes the connection. If output arrived
// after a complete close, the kernel would reset the connection, and the host
// could lose the last data.
func (c *upgradedConn) discardOutput(conn net.Conn) {
	defer c.body.Close()
	c.reading.Lock()
	defer c.reading.Unlock()
	if conn.SetReadDeadline(time.Now().Add(closePatience)) == nil {
		_, _ = io.Copy(io.Discard, conn)
	}
}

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
