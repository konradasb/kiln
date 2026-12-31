package kiln

import (
	"context"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"os"
	"sync/atomic"
	"time"
)

const (
	// migrationProtocol is the protocol of a migration after the upgrade.
	migrationProtocol = "kiln-migration"

	// outcomeTimeout is the time limit for the outcome of a cancelled migration,
	// which can be too late to cancel. Kiln itself waits for the destination for
	// no more than ten seconds.
	outcomeTimeout = 15 * time.Second
)

// receiveVM is a request to receive a VM from another process.
type receiveVM struct {
	Overrides Overrides `json:"overrides,omitzero"`
}

// migrateVM is a request to migrate a VM.
type migrateVM struct {
	Connection passedFile `json:"connection"`
	MaxPauseMS int64      `json:"max_pause_ms,omitempty"`
	// CopyOverlays is unknown to Kiln 1.0, which refuses the request.
	CopyOverlays []string `json:"copy_overlays,omitempty"`
}

// migration contains the options of [Client.Migrate].
type migration struct {
	overrides    Overrides
	maxPause     time.Duration
	copyOverlays []string
}

// MigrationOption is an option of [Client.Migrate].
type MigrationOption interface {
	applyToMigration(*migration)
}

// maxPauseOption is the type of [WithMaxPause].
type maxPauseOption time.Duration

func (o maxPauseOption) applyToMigration(migration *migration) {
	migration.maxPause = max(time.Duration(o), time.Millisecond)
}

// WithMaxPause specifies the maximum pause of the guest for the memory and the
// copied overlays that remain at the end of a migration. If Kiln expects a
// longer pause, the migration fails. The default is 300 ms.
func WithMaxPause(pause time.Duration) MigrationOption {
	return maxPauseOption(pause)
}

// copiedOverlaysOption is the type of [WithCopiedOverlays].
type copiedOverlaysOption []string

func (o copiedOverlaysOption) applyToMigration(migration *migration) {
	migration.copyOverlays = append(migration.copyOverlays, o...)
}

// WithCopiedOverlays copies the persistent overlays of the disks with these IDs.
// The destination creates the files, which must not exist there, and needs only
// the image and the layers of each disk. The files at the source remain, and are
// outdated. Both hosts need a later version than Kiln 1.0.
func WithCopiedOverlays(disks ...string) MigrationOption {
	return copiedOverlaysOption(disks)
}

// Migrate migrates a VM to the process of another client, which must have no VM
// yet, and returns the stopped VM. The guest runs while its memory is copied,
// except for a short pause at the end. On success, the VM runs at the
// destination, and this process has a stopped VM with the reason
// [StopMigrated].
//
// The destination can be on another host, but the VM must be on this one. All
// disks must be on storage that both hosts share, except the contents of
// temporary overlays and of the overlays in [WithCopiedOverlays], which are
// copied. [WithOverrides] specifies the settings that differ at the destination,
// such as the paths of sockets. For a destination on another host, all data
// passes through this program, which must exist until the end.
//
// The end of the context cancels the migration. If it is too late for that,
// Migrate waits for the outcome for up to 15 s, and returns it. Without a
// response, the error is [ErrMigrationOutcomeUnknown], and also matches the
// cause of the context.
//
// After an error, the guest continues to run at the source, except if the error
// is [ErrMigrationOutcomeUnknown] or [ErrInterrupted]. The guest may then run at
// the destination.
func (c *Client) Migrate(
	ctx context.Context, name string, destination *Client, options ...MigrationOption,
) (*VM, error) {
	if c.remote != nil {
		return nil, errFilesNotSent
	}
	var chosen migration
	for _, option := range options {
		option.applyToMigration(&chosen)
	}
	// This reports a wrong name before the destination waits for a VM.
	if _, err := c.VM(ctx, name); err != nil {
		return nil, err
	}
	socket, err := destination.receive(ctx, chosen.overrides)
	if err != nil {
		return nil, err
	}
	defer socket.Close()
	var files passedFiles
	body := migrateVM{
		Connection: files.add(socket), MaxPauseMS: chosen.maxPause.Milliseconds(),
		CopyOverlays: chosen.copyOverlays,
	}
	return c.sendMigration(ctx, request{
		method: http.MethodPost, path: vmPath(name, "migrations"), body: body, files: files,
	})
}

// sendMigration requests a migration. If the context ends before the response,
// it ends the sending direction of the connection. Kiln then cancels the
// migration if possible, and otherwise completes it. It responds in both cases.
func (c *Client) sendMigration(ctx context.Context, r request) (*VM, error) {
	open, abandon := context.WithCancel(context.WithoutCancel(ctx))
	defer abandon()
	connected := make(chan net.Conn, 1)
	var mayBeSent atomic.Bool
	r.connected = func(conn net.Conn) {
		mayBeSent.Store(true)
		connected <- conn
	}
	stop := context.AfterFunc(ctx, func() {
		select {
		case conn := <-connected:
			// After an error, the connection has ended, and so does the request.
			_ = conn.(interface{ CloseWrite() error }).CloseWrite()
			time.AfterFunc(outcomeTimeout, abandon)
		default:
			abandon()
		}
	})
	defer stop()
	vm, err := do[VM](open, c, r)
	if ctx.Err() == nil || err == nil {
		return vm, err
	}
	var problem *Error
	switch hasResponse := errors.As(err, &problem); {
	case hasResponse && problem.Code != ErrMigrationInterrupted:
		return nil, err
	case hasResponse || !mayBeSent.Load():
		return nil, context.Cause(ctx)
	}
	return nil, fmt.Errorf("kiln: the source did not respond to the cancellation of the migration (%w): %w",
		context.Cause(ctx), ErrMigrationOutcomeUnknown)
}

// receive prepares the process for the arrival of a VM. It returns the
// connection for it, which is always a Unix socket.
func (c *Client) receive(ctx context.Context, overrides Overrides) (*os.File, error) {
	conn, err := c.upgrade(ctx, request{
		method: http.MethodPost, path: "/v1/migrations", body: receiveVM{Overrides: overrides},
	}, migrationProtocol)
	if err != nil {
		return nil, err
	}
	if upgraded, isUpgraded := conn.(*upgradedConn); isUpgraded {
		if local, isLocal := upgraded.Conn.(*fileConn); isLocal {
			defer conn.Close()
			return local.File()
		}
	}
	return relayConn(conn)
}

// relayConn returns a Unix socket that stands for a TLS connection, which cannot
// be passed to another process. Each of the two ends with the other.
func relayConn(conn net.Conn) (*os.File, error) {
	near, far, err := socketPair()
	if err != nil {
		conn.Close()
		return nil, err
	}
	copyAll := func(to io.WriteCloser, from io.ReadCloser) {
		defer to.Close()
		defer from.Close()
		// An error of one side ends the other.
		_, _ = io.Copy(to, from)
	}
	go copyAll(near, conn)
	go copyAll(conn, near)
	return far, nil
}
