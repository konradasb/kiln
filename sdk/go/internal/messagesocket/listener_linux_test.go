package messagesocket

import (
	"context"
	"errors"
	"io"
	"log/slog"
	"net"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func TestAProcessCannotHaveTooManyConnections(t *testing.T) {
	path := filepath.Join(t.TempDir(), "kiln.sock")
	listener, err := Listen(path)
	if err != nil {
		t.Fatal(err)
	}
	var log strings.Builder
	// Serve confirms each connection, and then waits for its end.
	acceptor := Acceptor{
		Serve: func(_ context.Context, connection *net.UnixConn) error {
			defer connection.Close()
			_, _ = connection.Write([]byte("accepted"))
			_, _ = connection.Read(make([]byte, 1))
			return nil
		},
		Limit: 2, Failure: "cannot serve", Log: slog.New(slog.NewTextHandler(&log, nil)),
	}
	ctx, cancel := context.WithCancel(t.Context())
	served := make(chan error, 1)
	go func() { served <- acceptor.Accept(ctx, listener) }()

	// connect returns a connection and the first message of the server.
	connect := func() (*net.UnixConn, string) {
		t.Helper()
		connection, err := net.DialUnix("unixpacket", nil, &net.UnixAddr{Name: path, Net: "unixpacket"})
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { connection.Close() })
		if err := connection.SetDeadline(time.Now().Add(patience)); err != nil {
			t.Fatal(err)
		}
		message := make([]byte, 1000)
		size, err := connection.Read(message)
		if err != nil {
			t.Fatal(err)
		}
		return connection, string(message[:size])
	}
	first, _ := connect()
	second, _ := connect()
	refused, message := connect()
	if message != refusal {
		t.Errorf("got %s", message)
	}
	if _, err := refused.Read(make([]byte, 1)); err != io.EOF {
		t.Errorf("the connection is open: %v", err)
	}
	connect()
	first.Close()
	// The server counts the first connection until it has noticed the end.
	third, message := connect()
	for message == refusal {
		time.Sleep(time.Millisecond)
		third, message = connect()
	}
	second.Close()
	third.Close()
	cancel()
	if err := <-served; err != nil {
		t.Error(err)
	}
	// The first refusal has a message of its own, and the others share one.
	lines := strings.Split(strings.TrimSpace(log.String()), "\n")
	if len(lines) != 2 || !strings.Contains(lines[0], tooMany) || !strings.Contains(lines[1], "omitted=") {
		t.Errorf("the log contains %s", &log)
	}
}

func TestFailedConnectionsInALoopShareAMessage(t *testing.T) {
	path := filepath.Join(t.TempDir(), "kiln.sock")
	listener, err := Listen(path)
	if err != nil {
		t.Fatal(err)
	}
	var log strings.Builder
	const count = 20
	served := make(chan struct{}, count)
	acceptor := Acceptor{
		Serve: func(_ context.Context, connection *net.UnixConn) error {
			defer func() { served <- struct{}{} }()
			connection.Close()
			return errors.New("invalid message")
		},
		Limit: count, Failure: "cannot serve", Log: slog.New(slog.NewTextHandler(&log, nil)),
	}
	ctx, cancel := context.WithCancel(t.Context())
	ended := make(chan error, 1)
	go func() { ended <- acceptor.Accept(ctx, listener) }()
	for range count {
		connection, err := net.DialUnix("unixpacket", nil, &net.UnixAddr{Name: path, Net: "unixpacket"})
		if err != nil {
			t.Fatal(err)
		}
		connection.Close()
		<-served
	}
	cancel()
	if err := <-ended; err != nil {
		t.Error(err)
	}
	lines := strings.Split(strings.TrimSpace(log.String()), "\n")
	if len(lines) != 2 || strings.Contains(lines[0], "omitted=") || !strings.Contains(lines[1], "omitted=19") {
		t.Errorf("the log contains %s", &log)
	}
}
