package kiln

import (
	"context"
	"crypto/rand"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"net"
	"os"
	"os/exec"
	"strings"
	"syscall"
	"time"
)

const (
	// launchPatience is the time limit for the start of a process, which normally
	// takes some milliseconds.
	launchPatience = 10 * time.Second

	// launchInterval is the interval between attempts to connect.
	launchInterval = 500 * time.Microsecond

	// releasePatience is the time limit for a killed process to release its
	// socket, and releaseInterval the time between two checks. Each check is a
	// connection that a running process has to accept. The kernel closes the files
	// of a killed process one after another, so Kiln waits for the same time.
	releasePatience = 500 * time.Millisecond
	releaseInterval = 20 * time.Millisecond

	// answerPatience is the time limit for the answer of a process that listens on
	// the socket.
	answerPatience = time.Second

	// endPatience is the time limit for the end of a process after SIGTERM. Kiln
	// reacts only after its wait for a socket in use.
	endPatience = time.Second

	// invalidArguments is the exit code of Kiln for an invalid command line.
	invalidArguments = 2

	// maxLastWords is the maximum size of the process output in an error.
	maxLastWords = 4 << 10

	// maxSocketPath is the maximum length of the path of a Unix socket. A zero
	// follows the path.
	maxSocketPath = len(syscall.RawSockaddrUnix{}.Path) - 1
)

// ErrSocketInUse means that another process already listens on the socket.
var ErrSocketInUse = errors.New("kiln: another process already listens on the socket")

// Process is a Kiln process that [Launch] or [LaunchInJail] started, together
// with a client for its API.
type Process struct {
	*Client

	command *exec.Cmd
	ended   chan struct{}
	err     error
}

// Launch starts a Kiln process with an API socket, and waits until it accepts
// connections.
//
// The command contains the program, such as exec.Command("kiln"), and optional
// process attributes, such as files, environment variables or a user. Launch
// adds the arguments. The standard output receives the output of the guest,
// unless the spec says otherwise. If Stderr is not set, an error of Launch
// contains the messages of Kiln.
//
// If another process listens on the socket, Launch waits for up to 500 ms, because
// a killed process can release its socket late. Then it returns [ErrSocketInUse].
//
// The program must have the version of this package or a later one.
//
// The context applies only to the start. The process ends when its VM is
// deleted, and survives the end of this program.
func Launch(ctx context.Context, command *exec.Cmd, socket string) (*Process, error) {
	return launch(ctx, command, []string{"serve", "--socket=" + socket}, socket)
}

// launch starts Kiln with arguments that make it serve an API socket.
func launch(
	ctx context.Context, command *exec.Cmd, arguments []string, socket string,
) (*Process, error) {
	if ctx.Err() != nil {
		return nil, fmt.Errorf("kiln: cannot start Kiln: %w", context.Cause(ctx))
	}
	// A jail makes the path longer than it is for Kiln, which would then serve
	// without clients.
	if len(socket) > maxSocketPath {
		return nil, fmt.Errorf("kiln: the socket path of %d bytes exceeds the limit of %d: %s",
			len(socket), maxSocketPath, socket)
	}
	// Otherwise the existing process would be mistaken for the new one.
	if err := waitUntilFree(ctx, socket); err != nil {
		return nil, err
	}
	var messages *os.File
	if command.Stderr == nil {
		file, err := namelessFile()
		if err != nil {
			return nil, fmt.Errorf("kiln: cannot start Kiln: %w", err)
		}
		defer file.Close()
		messages, command.Stderr = file, file
	}
	// Another process can take the socket in the meantime. The process reports this
	// ID, which a wrapper such as sudo passes on, unlike open files and environment
	// variables.
	id := newLaunchID()
	command.Args = append(append(command.Args, arguments...), "--launch-id="+id)
	if err := command.Start(); err != nil {
		return nil, fmt.Errorf("kiln: cannot start Kiln: %w", err)
	}
	process := &Process{Client: NewClient(socket), command: command, ended: make(chan struct{})}
	go func() {
		process.err = command.Wait()
		close(process.ended)
	}()
	if err := process.waitUntilItServes(ctx, id); err != nil {
		process.end()
		return nil, fmt.Errorf("kiln: Kiln did not start: %w%s", err, lastWords(messages))
	}
	return process, nil
}

// waitUntilFree waits until no process listens on a socket, for a limited time.
func waitUntilFree(ctx context.Context, socket string) error {
	started := time.Now()
	for serves(socket) {
		if time.Since(started) >= releasePatience {
			return fmt.Errorf("%w: %s", ErrSocketInUse, socket)
		}
		select {
		case <-ctx.Done():
			return fmt.Errorf("kiln: cannot start Kiln: %w", context.Cause(ctx))
		case <-time.After(releaseInterval):
		}
	}
	return nil
}

// newLaunchID returns an ID that no other launch has.
func newLaunchID() string {
	id := make([]byte, 8)
	// This never fails.
	_, _ = rand.Read(id)
	return hex.EncodeToString(id)
}

// waitUntilItServes waits until this process, which has the launch ID, serves at
// the socket.
func (p *Process) waitUntilItServes(ctx context.Context, id string) error {
	ctx, cancel := context.WithTimeoutCause(ctx, launchPatience, errors.New("the process was not ready in time"))
	defer cancel()
	interval := launchInterval
	isTaken := false
	for {
		switch owner := p.servedLaunch(ctx); {
		case owner != nil && *owner == id:
			return nil
		case owner != nil:
			// This process waits for the socket for a short time, and then ends.
			isTaken, interval = true, releaseInterval
		}
		select {
		case <-p.ended:
			if isTaken {
				return fmt.Errorf("%w: %s", ErrSocketInUse, p.socket)
			}
			return p.reasonForEnd()
		case <-ctx.Done():
			return context.Cause(ctx)
		case <-time.After(interval):
		}
	}
}

// servedLaunch returns the launch ID of the process that serves at the socket,
// which is empty if the process reports none or does not answer in time. The
// result is nil if no process serves there.
func (p *Process) servedLaunch(ctx context.Context) *string {
	ctx, cancel := context.WithTimeout(ctx, answerPatience)
	defer cancel()
	version, err := p.Version(ctx)
	switch {
	case err == nil:
		return &version.LaunchID
	// A process that ends closes its connections.
	case errors.Is(err, ErrNotConnected), errors.Is(err, ErrInterrupted):
		return nil
	}
	return new(string)
}

// reasonForEnd returns the error of a process that has ended before it was
// ready.
func (p *Process) reasonForEnd() error {
	var exit *exec.ExitError
	switch {
	case p.err == nil:
		return errors.New("the process ended before it was ready")
	case errors.As(p.err, &exit) && exit.ExitCode() == invalidArguments:
		return fmt.Errorf("the program refused its arguments, and must have the version of this "+
			"package or a later one: %w", p.err)
	}
	return p.err
}

// end ends a process that is not ready. A wrapper such as sudo passes SIGTERM on
// to Kiln, which then removes its socket.
func (p *Process) end() {
	// The process may have ended already.
	_ = p.command.Process.Signal(syscall.SIGTERM)
	select {
	case <-p.ended:
	case <-time.After(endPatience):
		_ = p.Kill()
		<-p.ended
	}
}

// PID returns the process ID.
func (p *Process) PID() int {
	return p.command.Process.Pid
}

// Exited waits until the process has ended, which happens when its VM is
// deleted. It returns the error of [exec.Cmd.Wait]. It is safe for concurrent
// use.
func (p *Process) Exited(ctx context.Context) error {
	select {
	case <-p.ended:
		return p.err
	case <-ctx.Done():
		return context.Cause(ctx)
	}
}

// Kill kills the process together with its VM.
func (p *Process) Kill() error {
	return p.command.Process.Kill()
}

// serves returns whether a process listens on a socket. A process that was
// killed can leave an unused socket behind.
func serves(socket string) bool {
	conn, err := net.Dial("unix", socket)
	if err != nil {
		// Only a process that listens has an accept queue, which is full.
		return errors.Is(err, syscall.EAGAIN)
	}
	conn.Close()
	return true
}

// namelessFile creates a file that is deleted once it is closed. A pipe would
// break when this program ends before Kiln does.
func namelessFile() (*os.File, error) {
	file, err := os.CreateTemp("", "kiln-messages-*")
	if err != nil {
		return nil, err
	}
	if err := os.Remove(file.Name()); err != nil {
		file.Close()
		return nil, err
	}
	return file, nil
}

// lastWords returns the output on the standard error, if it is available.
func lastWords(messages *os.File) string {
	if messages == nil {
		return ""
	}
	text, err := io.ReadAll(io.NewSectionReader(messages, 0, maxLastWords))
	if err != nil || len(text) == 0 {
		return ""
	}
	return ": " + strings.TrimSpace(string(text))
}
