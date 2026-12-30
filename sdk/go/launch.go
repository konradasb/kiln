package kiln

import (
	"context"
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

	// maxLastWords is the maximum size of the process output in an error.
	maxLastWords = 4 << 10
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
	// Otherwise the existing process would be mistaken for the new one.
	if serves(socket) {
		return nil, fmt.Errorf("%w: %s", ErrSocketInUse, socket)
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
	command.Args = append(command.Args, arguments...)
	if err := command.Start(); err != nil {
		return nil, fmt.Errorf("kiln: cannot start Kiln: %w", err)
	}
	process := &Process{Client: NewClient(socket), command: command, ended: make(chan struct{})}
	go func() {
		process.err = command.Wait()
		close(process.ended)
	}()
	if err := process.waitUntilItServes(ctx); err != nil {
		// The process may have ended already.
		_ = process.Kill()
		<-process.ended
		return nil, fmt.Errorf("kiln: Kiln did not start: %w%s", err, lastWords(messages))
	}
	return process, nil
}

// waitUntilItServes waits until clients can connect.
func (p *Process) waitUntilItServes(ctx context.Context) error {
	ctx, cancel := context.WithTimeoutCause(ctx, launchPatience, errors.New("the process was not ready in time"))
	defer cancel()
	ticker := time.NewTicker(launchInterval)
	defer ticker.Stop()
	for !serves(p.socket) {
		select {
		case <-p.ended:
			if p.err != nil {
				return p.err
			}
			return errors.New("the process ended before it was ready")
		case <-ctx.Done():
			return context.Cause(ctx)
		case <-ticker.C:
		}
	}
	return nil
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
