package kiln

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"io"
	"net"
	"sync"
	"sync/atomic"
	"syscall"
)

// maxErrorOutput is the maximum size of the standard error in an [ExitError].
const maxErrorOutput = 32 << 10

// defaultMaxOutput is the default of [Cmd.MaxOutput] for output in memory. It is
// large enough for ordinary commands, and small enough for the memory of a host
// that runs many of them.
const defaultMaxOutput = 16 * MiB

// TerminalSize is the size of a terminal in characters.
type TerminalSize struct {
	// Rows is the number of lines.
	Rows uint16 `json:"rows"`

	// Columns is the number of characters in a line.
	Columns uint16 `json:"columns"`
}

// Cmd is a command in a guest, modelled on [os/exec.Cmd]. Create one with
// [Agent.Command], set its fields, and call Run, Output, CombinedOutput or
// Start. A Cmd cannot be reused.
type Cmd struct {
	// Args contains the program, as a path or a name to look up in PATH, and its
	// arguments. Pipes and variables require a shell: "sh", "-c", "ls | wc -l".
	Args []string

	// Env contains environment variables in addition to PATH, HOME, USER, LOGNAME
	// and TERM, which the agent sets.
	Env map[string]string

	// Dir is the working directory. The default is the home directory of the user.
	Dir string

	// User is the user in the guest: a name or an ID, optionally with a group,
	// such as "1000:1000". The default is root.
	User string

	// Terminal gives the command a terminal of this size. All output is then
	// written to Stdout.
	Terminal *TerminalSize

	// Stdin is the standard input. If it is nil, there is no input. Wait does not
	// wait until all of Stdin has been read. If a read fails, the input ends there,
	// and Wait returns the error of a command that was successful otherwise.
	Stdin io.Reader

	// Stdout and Stderr receive the output. If one is nil, its output is
	// discarded. They can be the same writer, because at most one goroutine at a
	// time writes to them.
	Stdout, Stderr io.Writer

	// MaxOutput is the maximum size of the standard output and the standard error
	// together, without discarded output. If the command writes more, it is killed,
	// and the error matches [ErrGuestDataTooLarge]. The default is 16 MiB for Output
	// and CombinedOutput, which keep the output in memory, and unlimited for Run and
	// Start.
	MaxOutput ByteSize

	agent *Agent
	ctx   context.Context
	conn  net.Conn
	stop  func() bool
	ended chan struct{}
	err   error
	// output is the limit for the output, and belongs to the receiving goroutine.
	output sizeLimit
	// sending is locked while a message is sent.
	sending sync.Mutex
	// inputError is the error of Stdin, if there was one.
	inputError atomic.Pointer[error]
}

// ExitError is the result of an unsuccessful command.
type ExitError struct {
	// Code is the exit code, if the command exited.
	Code int

	// Signal is the number in Linux of the signal that killed the command, or
	// zero.
	Signal int

	// Stderr is the beginning of the standard error, if the command was run by
	// [Cmd.Output] without a [Cmd.Stderr].
	Stderr []byte
}

// Error describes the result.
func (e *ExitError) Error() string {
	if e.Signal != 0 {
		return fmt.Sprintf("signal %d", e.Signal)
	}
	return fmt.Sprintf("exit status %d", e.Code)
}

// ExitCode returns the exit code that a shell would report: that of the
// command, or 128 plus the number of the signal.
func (e *ExitError) ExitCode() int {
	if e.Signal != 0 {
		return 128 + e.Signal
	}
	return e.Code
}

// Command returns a command that runs a program in the guest.
func (a *Agent) Command(program string, arguments ...string) *Cmd {
	return &Cmd{Args: append([]string{program}, arguments...), agent: a}
}

// Run runs the command and waits until it has ended. The error is an
// [*ExitError] if the command was unsuccessful, and an [*AgentError] if it
// could not be started. If the context ends, all processes of the command are
// killed, except those that have created a session of their own.
func (c *Cmd) Run(ctx context.Context) error {
	if err := c.Start(ctx); err != nil {
		return err
	}
	return c.Wait()
}

// Output runs the command, and returns its standard output, even with an error.
func (c *Cmd) Output(ctx context.Context) ([]byte, error) {
	if c.Stdout != nil {
		return nil, errors.New("kiln: Stdout is already set")
	}
	var output bytes.Buffer
	c.Stdout = &output
	var errorOutput prefixWriter
	if c.Stderr == nil {
		c.Stderr = &errorOutput
	}
	err := c.runInMemory(ctx)
	if exit := (*ExitError)(nil); errors.As(err, &exit) {
		exit.Stderr = errorOutput.kept
	}
	return output.Bytes(), err
}

// CombinedOutput runs the command, and returns its standard output and its
// standard error together, even with an error.
func (c *Cmd) CombinedOutput(ctx context.Context) ([]byte, error) {
	if c.Stdout != nil || c.Stderr != nil {
		return nil, errors.New("kiln: Stdout or Stderr is already set")
	}
	var output bytes.Buffer
	c.Stdout, c.Stderr = &output, &output
	err := c.runInMemory(ctx)
	return output.Bytes(), err
}

// runInMemory runs a command whose output is kept in memory.
func (c *Cmd) runInMemory(ctx context.Context) error {
	if c.MaxOutput == 0 {
		c.MaxOutput = defaultMaxOutput
	}
	return c.Run(ctx)
}

// Start starts the command. If the program does not exist, Wait returns the
// error.
func (c *Cmd) Start(ctx context.Context) error {
	if c.agent == nil || len(c.Args) == 0 || c.ended != nil {
		return errors.New("kiln: the command has no agent or program, or was already started")
	}
	conn, err := c.agent.connect(ctx)
	if err != nil {
		return err
	}
	c.ctx, c.conn, c.ended = ctx, conn, make(chan struct{})
	c.output = newSizeLimit(unlimited)
	if c.MaxOutput != 0 {
		c.output = newSizeLimit(c.MaxOutput)
	}
	// The agent kills the command when the connection is closed.
	c.stop = context.AfterFunc(ctx, func() { conn.Close() })
	run := &runCommand{
		Program:     c.Args[0],
		Arguments:   c.Args[1:],
		Environment: c.Env,
		Directory:   c.Dir,
		User:        c.User,
		Terminal:    c.Terminal,
	}
	if err := c.send(messageRequest, agentRequest{Run: run}); err != nil {
		c.end(err)
		return c.err
	}
	go c.sendInput()
	go func() { c.end(c.receive()) }()
	return nil
}

// end stores the result of the command, which Wait then returns, and closes the
// connection.
func (c *Cmd) end(err error) {
	c.err = c.failure(err)
	c.stop()
	c.conn.Close()
	close(c.ended)
}

// Wait waits until the command has ended and all of its output is written.
func (c *Cmd) Wait() error {
	if c.ended == nil {
		return errors.New("kiln: the command was not started")
	}
	<-c.ended
	return c.err
}

// Signal sends a signal to the command. It has no effect if the command has
// ended. While the command does not read its input, the signal waits behind this
// input.
//
// The signal has the number of this host, such as [syscall.SIGUSR1]. The
// function fails for zero, for real-time signals, and for signals that Linux
// does not have.
func (c *Cmd) Signal(signal syscall.Signal) error {
	number, err := linuxSignal(signal)
	if err != nil {
		return err
	}
	return c.control(commandControl{Signal: number})
}

// Resize changes the size of the terminal.
func (c *Cmd) Resize(size TerminalSize) error {
	return c.control(commandControl{Resize: &size})
}

// control sends a control message for the command.
func (c *Cmd) control(control commandControl) error {
	if c.ended == nil {
		return errors.New("kiln: the command was not started")
	}
	err := c.send(messageControl, control)
	if err == nil || isGone(err) {
		return nil
	}
	return err
}

// send sends a document to the agent.
func (c *Cmd) send(kind messageKind, document any) error {
	c.sending.Lock()
	defer c.sending.Unlock()
	return writeDocument(c.conn, kind, document)
}

// sendInput sends all input, followed by the end of the input. If this fails,
// the command has ended, or receive reports the reason.
func (c *Cmd) sendInput() {
	write := func(content []byte) error {
		c.sending.Lock()
		defer c.sending.Unlock()
		return writeMessage(c.conn, messageInput, content)
	}
	if c.Stdin != nil {
		content := make([]byte, maxContentSize)
		for {
			count, err := c.Stdin.Read(content)
			if count > 0 && write(content[:count]) != nil {
				return
			}
			if err != nil {
				c.failInput(err)
				break
			}
		}
	}
	_ = write(nil)
}

// failInput stores the error of Stdin, unless it is the end of the input. The
// input of the command then ends like a complete one, so Wait reports the error.
func (c *Cmd) failInput(err error) {
	if errors.Is(err, io.EOF) {
		return
	}
	err = fmt.Errorf("kiln: cannot read the input of the command: %w", err)
	c.inputError.Store(&err)
}

// result returns the result of a command that has ended.
func (c *Cmd) result(ending ending) error {
	if err := ending.result(); err != nil {
		return err
	}
	if failure := c.inputError.Load(); failure != nil {
		return *failure
	}
	return nil
}

// receive processes the messages of the agent until the command has ended.
func (c *Cmd) receive() error {
	for {
		kind, content, err := readMessage(c.conn)
		if err != nil {
			return err
		}
		switch kind {
		case messageOutput:
			err = c.writeOutput(c.Stdout, content)
		case messageErrorOutput:
			err = c.writeOutput(c.Stderr, content)
		case messageEnded:
			var ending ending
			if err := readDocument(content, &ending); err != nil {
				return err
			}
			return c.result(ending)
		case messageRefused:
			return refusalOf(content)
		default:
			return strayMessage(kind)
		}
		if err != nil {
			return err
		}
	}
}

// failure returns the cause of an error, which is that of the context if it has
// ended.
func (c *Cmd) failure(err error) error {
	exit := (*ExitError)(nil)
	if err != nil && !errors.As(err, &exit) && c.ctx.Err() != nil {
		return context.Cause(c.ctx)
	}
	return err
}

// writeOutput writes output up to the limit, unless it is discarded.
func (c *Cmd) writeOutput(sink io.Writer, content []byte) error {
	if sink == nil {
		return nil
	}
	permitted := content[:c.output.take(ByteSize(len(content)))]
	_, err := sink.Write(permitted)
	if err == nil && len(permitted) < len(content) {
		err = c.output.exceeded("the output of a command")
	}
	return err
}

// isGone returns whether a message was not sent because the command has ended.
func isGone(err error) bool {
	return errors.Is(err, net.ErrClosed) || isEndedByPeer(err)
}

// prefixWriter stores the beginning of the written data.
type prefixWriter struct {
	kept []byte
}

func (w *prefixWriter) Write(content []byte) (int, error) {
	room := maxErrorOutput - len(w.kept)
	w.kept = append(w.kept, content[:min(room, len(content))]...)
	return len(content), nil
}
