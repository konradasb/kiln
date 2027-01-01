package kiln

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"net"
	"os"
	"path/filepath"
	"reflect"
	"runtime/debug"
	"strings"
	"sync/atomic"
	"syscall"
	"testing"
	"testing/iotest"
	"time"
	"unicode"
)

func TestDialGuestWaitsUntilSomebodyListens(t *testing.T) {
	answers := []string{"refused port-closed\n", "refused port-closed\n", "connected\nhello"}
	socket := serveConnections(t, func(conn *net.UnixConn) {
		if line, _ := readShortLine(conn); line != "connect 80" {
			t.Error(line)
		}
		io.WriteString(conn, answers[0])
		answers = answers[1:]
	})
	conn, err := DialGuest(t.Context(), socket, 80)
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close()
	if text, _ := io.ReadAll(conn); string(text) != "hello" {
		t.Errorf("got %q", text)
	}
}

func TestDialGuestSaysWhyItGaveUp(t *testing.T) {
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	var attempts atomic.Int32
	socket := serveConnections(t, func(conn *net.UnixConn) {
		readShortLine(conn)
		// The second attempt shows that the client has received the first answer.
		if attempts.Add(1) == 2 {
			cancel()
		}
		io.WriteString(conn, "refused port-closed\n")
	})
	_, err := DialGuest(ctx, socket, 80)
	if !errors.Is(err, ErrPortClosed) || !errors.Is(err, context.Canceled) {
		t.Error(err)
	}
	socket = serveConnections(t, func(conn *net.UnixConn) {
		readShortLine(conn)
		io.WriteString(conn, "refused reset\n")
	})
	if _, err := DialGuest(t.Context(), socket, 80); !strings.HasSuffix(err.Error(), "refused: reset") {
		t.Error(err)
	}
}

// endedContext ends when a connection is established. It has no channel, so
// that nothing but [context.Context.Err] shows it.
type endedContext struct {
	context.Context
	isConnected *bool
}

func (c endedContext) Done() <-chan struct{} { return nil }

func (c endedContext) Err() error {
	if *c.isConnected {
		return context.Canceled
	}
	return nil
}

// answeringConn is a connection to a guest that sends an answer.
type answeringConn struct {
	net.Conn
	answer      *strings.Reader
	isConnected *bool
}

func (c answeringConn) Write(data []byte) (int, error) { return len(data), nil }
func (c answeringConn) Close() error                   { return nil }

func (c answeringConn) Read(data []byte) (int, error) {
	*c.isConnected = c.answer.Size() == int64(len("connected\n")) && c.answer.Len() == 1
	return c.answer.Read(data)
}

func TestARefusalCanPrecedeTheRequestOfAPort(t *testing.T) {
	refused := guestVsock{open: func(context.Context) (net.Conn, error) {
		ends, err := syscall.Socketpair(syscall.AF_UNIX, syscall.SOCK_STREAM, 0)
		if err != nil {
			return nil, err
		}
		syscall.Write(ends[1], []byte("refused too-many-connections\n"))
		syscall.Close(ends[1])
		file := os.NewFile(uintptr(ends[0]), "socket")
		defer file.Close()
		return net.FileConn(file)
	}}
	_, err := refused.dial(t.Context(), 80)
	if err == nil || !strings.Contains(err.Error(), "refused: too-many-connections") {
		t.Error(err)
	}
}

func TestTheEndOfAConnectionHasSeveralErrors(t *testing.T) {
	for _, code := range []syscall.Errno{syscall.EPIPE, syscall.ECONNRESET, syscall.ENOTCONN} {
		if err := (&net.OpError{Op: "write", Err: os.NewSyscallError("write", code)}); !isGone(err) {
			t.Errorf("%v is another failure", err)
		}
	}
}

func TestAConnectionIsNotLostAtTheEndOfTheContext(t *testing.T) {
	isConnected := false
	answers := []string{"refused port-closed\n", "connected\n"}
	vsock := guestVsock{interval: time.Millisecond, open: func(context.Context) (net.Conn, error) {
		answer := strings.NewReader(answers[0])
		answers = answers[1:]
		return answeringConn{answer: answer, isConnected: &isConnected}, nil
	}}
	conn, err := vsock.dial(endedContext{t.Context(), &isConnected}, 80)
	if conn == nil || err != nil {
		t.Errorf("got %v, %v", conn, err)
	}
}

func TestACommandHasItsInputAndOutput(t *testing.T) {
	agent := fakeAgent(t, func(guest fakeGuest) {
		guest.expect(messageRequest, `{"run":{"program":"sort","arguments":["-r"],`+
			`"environment":{"A":"b"},"directory":"/srv","user":"web"}}`)
		guest.expect(messageInput, "input")
		guest.expect(messageInput, "")
		guest.say(messageErrorOutput, "careful")
		guest.say(messageOutput, "one ")
		guest.say(messageOutput, "two")
		guest.say(messageEnded, `{"exited":3}`)
	})
	command := agent.Command("sort", "-r")
	command.Env, command.Dir, command.User = map[string]string{"A": "b"}, "/srv", "web"
	command.Stdin = strings.NewReader("input")
	output, err := command.Output(t.Context())
	var exit *ExitError
	if !errors.As(err, &exit) || exit.Code != 3 || string(exit.Stderr) != "careful" {
		t.Errorf("got %+v", err)
	}
	if string(output) != "one two" {
		t.Errorf("got %q", output)
	}
	if err := command.Run(t.Context()); err == nil {
		t.Error("the command ran twice")
	}
}

func TestAFailureOfTheInputIsReported(t *testing.T) {
	broken := errors.New("the disk is broken")
	for _, test := range []struct {
		ending   string
		expected error
	}{{`{"exited":0}`, broken}, {`{"exited":3}`, &ExitError{Code: 3}}} {
		agent := fakeAgent(t, func(guest fakeGuest) {
			guest.expect(messageRequest, `{"run":{"program":"cat"}}`)
			guest.expect(messageInput, "half")
			guest.expect(messageInput, "")
			guest.say(messageEnded, test.ending)
		})
		command := agent.Command("cat")
		command.Stdin = io.MultiReader(strings.NewReader("half"), iotest.ErrReader(broken))
		if err := command.Run(t.Context()); !reflect.DeepEqual(err, test.expected) && !errors.Is(err, test.expected) {
			t.Errorf("%s: got %v", test.ending, err)
		}
	}
}

func TestACommandEndsWithoutItsInput(t *testing.T) {
	ended := make(chan struct{})
	agent := fakeAgent(t, func(guest fakeGuest) {
		guest.expect(messageRequest, `{"run":{"program":"true"}}`)
		guest.say(messageEnded, `{"exited":0}`)
		// The input stays unread.
		<-ended
	})
	ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
	defer cancel()
	command := agent.Command("true")
	command.Stdin = bytes.NewReader(make([]byte, 16<<20))
	err := command.Run(ctx)
	close(ended)
	if err != nil {
		t.Error(err)
	}
}

func TestTheOutputIsLimited(t *testing.T) {
	talk := func(guest fakeGuest) {
		guest.expect(messageRequest, `{"run":{"program":"yes"}}`)
		guest.say(messageOutput, "123456")
		guest.say(messageErrorOutput, "1234")
	}
	agent := fakeAgent(t, func(guest fakeGuest) {
		talk(guest)
		guest.say(messageEnded, `{"exited":0}`)
	})
	// The client disconnects at the limit, so nothing more can be sent.
	interrupted := fakeAgent(t, talk)
	for limit, want := range map[ByteSize]string{0: "1234561234", 10: "1234561234", 9: "123456123"} {
		command := agent.Command("yes")
		if limit == 9 {
			command = interrupted.Command("yes")
		}
		command.MaxOutput = limit
		output, err := command.CombinedOutput(t.Context())
		if string(output) != want || errors.Is(err, ErrGuestDataTooLarge) != (limit == 9) {
			t.Errorf("limit %v: got %q, %v", limit, output, err)
		}
	}
	// Discarded output does not count.
	command := agent.Command("yes")
	var output strings.Builder
	command.Stdout, command.MaxOutput = &output, 6
	if err := command.Run(t.Context()); err != nil || output.String() != "123456" {
		t.Errorf("got %q, %v", output.String(), err)
	}
}

func TestACommandCanBeSignalledAndResized(t *testing.T) {
	inputEnded := make(chan struct{})
	agent := fakeAgent(t, func(guest fakeGuest) {
		guest.expect(messageRequest, `{"run":{"program":"top","terminal":{"rows":24,"columns":80}}}`)
		guest.expect(messageInput, "")
		close(inputEnded)
		guest.expect(messageControl, `{"resize":{"rows":50,"columns":132}}`)
		guest.expect(messageControl, `{"signal":15}`)
		guest.say(messageEnded, `{"signalled":15}`)
	})
	command := agent.Command("top")
	command.Terminal = &TerminalSize{Rows: 24, Columns: 80}
	if err := command.Start(t.Context()); err != nil {
		t.Fatal(err)
	}
	// The input ends first, so that the order is known to the fake agent.
	<-inputEnded
	if err := command.Resize(TerminalSize{Rows: 50, Columns: 132}); err != nil {
		t.Error(err)
	}
	if err := command.Signal(syscall.SIGTERM); err != nil {
		t.Error(err)
	}
	var exit *ExitError
	if err := command.Wait(); !errors.As(err, &exit) || exit.ExitCode() != 143 {
		t.Error(err)
	}
	if err := command.Signal(syscall.SIGTERM); err != nil {
		t.Error(err)
	}
}

func TestWhatAnAgentSaysIsNotTrusted(t *testing.T) {
	for name, say := range map[string]func(fakeGuest){
		"nothing":        func(fakeGuest) {},
		"no JSON":        func(guest fakeGuest) { guest.say(messageEnded, "{") },
		"no ending":      func(guest fakeGuest) { guest.say(messageEnded, "{}") },
		"another kind":   func(guest fakeGuest) { guest.say(99, "") },
		"a huge message": func(guest fakeGuest) { io.WriteString(guest.conn, "\x05\xff\xff\xff\xff") },
	} {
		agent := fakeAgent(t, func(guest fakeGuest) {
			guest.expect(messageRequest, `{"run":{"program":"id"}}`)
			guest.expect(messageInput, "")
			say(guest)
		})
		if err := agent.Command("id").Run(t.Context()); !errors.Is(err, ErrAgentProtocol) {
			t.Errorf("%s: %v", name, err)
		}
	}
}

func TestACommandEndsWithItsContext(t *testing.T) {
	ctx, cancel := context.WithCancel(t.Context())
	agent := fakeAgent(t, func(guest fakeGuest) {
		guest.expect(messageRequest, `{"run":{"program":"sleep"}}`)
		cancel()
		io.Copy(io.Discard, guest.conn)
	})
	if err := agent.Command("sleep").Run(ctx); !errors.Is(err, context.Canceled) {
		t.Error(err)
	}
}

func TestARefusalIsAnErrorOfFiles(t *testing.T) {
	agent := fakeAgent(t, func(guest fakeGuest) {
		readMessage(guest.conn)
		guest.say(messageRefused, `{"reason":"not-found","message":"no such program"}`)
	})
	err := agent.Command("nothing").Run(t.Context())
	if !errors.Is(err, fs.ErrNotExist) || errors.Is(err, fs.ErrPermission) {
		t.Error(err)
	}
	err = agent.CopyOut(t.Context(), "/nothing", filepath.Join(scratch(t), "copy"))
	if !errors.Is(err, fs.ErrNotExist) {
		t.Error(err)
	}
}

func TestARefusalCannotControlATerminal(t *testing.T) {
	agent := fakeAgent(t, func(guest fakeGuest) {
		readMessage(guest.conn)
		guest.say(messageRefused, `{"reason":"failed","message":"a\u001b[2J\u009b\nė"}`)
	})
	err := agent.Command("nothing").Run(t.Context())
	if err == nil || !strings.HasSuffix(err.Error(), ": a\ufffd[2J\ufffd\ufffdė") {
		t.Errorf("%q", err)
	}
}

func TestATreeIsCopiedIn(t *testing.T) {
	directory := filepath.Join(scratch(t), "site")
	os.MkdirAll(filepath.Join(directory, "a"), 0o750)
	os.WriteFile(filepath.Join(directory, "a", "page"), []byte("hello"), 0o640)
	os.WriteFile(filepath.Join(directory, "empty"), nil, 0o600)
	os.Symlink("a/page", filepath.Join(directory, "link"))
	os.Chmod(directory, 0o755)
	// The error text differs between Linux and macOS.
	link, err := os.Lstat(filepath.Join(directory, "link"))
	if err != nil {
		t.Fatal(err)
	}
	agent := fakeAgent(t, func(guest fakeGuest) {
		guest.expect(messageRequest, `{"write_files":{"path":"/srv","name":"site"}}`)
		guest.expect(messageEntry, `{"path":[],"kind":"directory","mode":493}`)
		guest.expect(messageEntry, `{"path":["a"],"kind":"directory","mode":488}`)
		guest.expect(messageEntry, `{"path":["a","page"],"kind":"file","mode":416}`)
		guest.expect(messageInput, "hello")
		guest.expect(messageEntry, `{"path":["empty"],"kind":"file","mode":384}`)
		guest.expect(messageEntry, fmt.Sprintf(
			`{"path":["link"],"kind":"link","target":"a/page","mode":%d}`, link.Mode().Perm()))
		guest.expect(messageInput, "")
		guest.say(messageEnded, `{"exited":0}`)
	})
	if err := agent.CopyIn(t.Context(), directory, "/srv"); err != nil {
		t.Error(err)
	}
}

func TestALinkWithAnInvalidTargetIsNotCopied(t *testing.T) {
	directory := filepath.Join(scratch(t), "site")
	os.Mkdir(directory, 0o755)
	if err := os.Symlink("caf\xe9", filepath.Join(directory, "link")); err != nil {
		t.Skip("this file system permits only UTF-8: ", err)
	}
	agent := fakeAgent(t, func(guest fakeGuest) {
		guest.expect(messageRequest, `{"write_files":{"path":"/srv","name":"site"}}`)
		if _, content, err := readMessage(guest.conn); err != nil || !strings.Contains(string(content), "directory") {
			t.Errorf("got %q, %v", content, err)
		}
		if _, content, err := readMessage(guest.conn); err == nil {
			t.Errorf("got %q", content)
		}
	})
	if err := agent.CopyIn(t.Context(), directory, "/srv"); err == nil {
		t.Error("the copy has another target")
	}
}

func TestTheNamesAboveACopyAreIrrelevant(t *testing.T) {
	directory := filepath.Join(scratch(t), "caf\xe9")
	if err := os.Mkdir(directory, 0o755); err != nil {
		t.Skip("this file system permits only UTF-8: ", err)
	}
	file := filepath.Join(directory, "page")
	if err := os.WriteFile(file, []byte("hello"), 0o600); err != nil {
		t.Fatal(err)
	}
	agent := fakeAgent(t, func(guest fakeGuest) {
		guest.expect(messageRequest, `{"write_files":{"path":"/srv","name":"page"}}`)
		guest.expect(messageEntry, `{"path":[],"kind":"file","mode":384}`)
		guest.expect(messageInput, "hello")
		guest.expect(messageInput, "")
		guest.say(messageEnded, `{"exited":0}`)
	})
	if err := agent.CopyIn(t.Context(), file, "/srv"); err != nil {
		t.Error(err)
	}
}

func TestAFileIsWritten(t *testing.T) {
	large := bytes.Repeat([]byte("x"), maxContentSize+1)
	agent := fakeAgent(t, func(guest fakeGuest) {
		guest.expect(messageRequest, `{"write_files":{"path":"/srv/job","name":""}}`)
		guest.expect(messageEntry, `{"path":[],"kind":"file","mode":448}`)
		guest.expect(messageInput, string(large[:maxContentSize]))
		guest.expect(messageInput, "x")
		guest.expect(messageInput, "")
		guest.say(messageEnded, `{"exited":0}`)
	})
	if err := agent.WriteFile(t.Context(), "/srv/job", large, 0o700); err != nil {
		t.Error(err)
	}
}

func TestWaitReturnsTheErrorOfACommandThatWasNotSent(t *testing.T) {
	agent := fakeAgent(t, func(fakeGuest) {})
	command := agent.Command("echo", strings.Repeat("x", maxContentSize))
	started := command.Start(t.Context())
	if started == nil {
		t.Fatal("the command was started")
	}
	waited := make(chan error, 1)
	go func() { waited <- command.Wait() }()
	select {
	case err := <-waited:
		if !errors.Is(err, started) {
			t.Errorf("got %v, want %v", err, started)
		}
	case <-time.After(5 * time.Second):
		t.Error("Wait does not return")
	}
}

// send makes a guest send a tree and then report success.
func send(messages ...string) func(fakeGuest) {
	return func(guest fakeGuest) {
		guest.expect(messageRequest, `{"read_files":{"path":"/srv/site"}}`)
		for _, message := range messages {
			kind := messageOutput
			if strings.HasPrefix(message, "{") {
				kind = messageEntry
			}
			// The client disconnects after an invalid message.
			if writeMessage(guest.conn, kind, []byte(message)) != nil {
				return
			}
		}
		_ = writeMessage(guest.conn, messageEnded, []byte(`{"exited":0}`))
	}
}

func TestATreeIsCopiedOut(t *testing.T) {
	agent := fakeAgent(t, send(
		`{"path":[],"kind":"directory","mode":320}`,
		`{"path":["page"],"kind":"file","mode":2541}`, "hel", "lo",
		`{"path":["link"],"kind":"link","target":"/etc","mode":511}`))
	directory := scratch(t)
	for range 2 {
		if err := agent.CopyOut(t.Context(), "/srv/site", directory); err != nil {
			t.Fatal(err)
		}
	}
	site := filepath.Join(directory, "site")
	content, err := os.ReadFile(filepath.Join(site, "page"))
	if err != nil || string(content) != "hello" {
		t.Errorf("got %q, %v", content, err)
	}
	if info, _ := os.Stat(filepath.Join(site, "page")); info.Mode()&^0o777 != 0 {
		t.Error(info.Mode())
	}
	if target, _ := os.Readlink(filepath.Join(site, "link")); target != "/etc" {
		t.Error(target)
	}
}

func TestAPathCanEndWithASlash(t *testing.T) {
	agent := fakeAgent(t, send(`{"path":[],"kind":"file","mode":420}`, "x"))
	for _, ending := range []string{"", "/", "//", "/.", "/./"} {
		target := filepath.Join(scratch(t), "copy")
		if err := agent.CopyOut(t.Context(), "/srv/site", target+ending); err != nil {
			t.Errorf("%q: %v", ending, err)
		}
		if content, err := os.ReadFile(target); err != nil || string(content) != "x" {
			t.Errorf("%q: got %q, %v", ending, content, err)
		}
	}
	for path, expected := range map[string]string{
		"/srv/site/.": "site", "site//": "site", "/": "", ".": "", "/srv/..": "", "/srv/../": "",
	} {
		if name, err := copyName(path); name != expected || (err == nil) != (expected != "") {
			t.Errorf("%q: got %q, %v", path, name, err)
		}
	}
}

func TestAFileNameOfTheGuestCannotControlATerminal(t *testing.T) {
	const root = `{"path":[],"kind":"directory","mode":493}`
	const name = `a\u001b[2J\u009b\n`
	for _, last := range []string{
		`{"path":["` + name + `"],"kind":"file","mode":420}`,
		`{"path":["` + name + `","b","c"],"kind":"file","mode":420}`,
		`{"path":["` + name + `/"],"kind":"file","mode":420}`,
	} {
		directory := `{"path":["` + name + `"],"kind":"directory","mode":493}`
		err := fakeAgent(t, send(root, directory, last)).CopyOut(t.Context(), "/srv/site", scratch(t))
		if err == nil || strings.ContainsFunc(err.Error(), unicode.IsControl) {
			t.Errorf("%s: got %q", last, err)
		}
	}
}

func TestACopyWithoutAFileIsAnError(t *testing.T) {
	target := filepath.Join(scratch(t), "copy")
	err := fakeAgent(t, send()).CopyOut(t.Context(), "/srv/site", target)
	if !errors.Is(err, ErrAgentProtocol) {
		t.Errorf("got %v", err)
	}
}

func TestACopyWithoutAnAgentClosesItsDirectory(t *testing.T) {
	// The garbage collector would close the directory later.
	defer debug.SetGCPercent(debug.SetGCPercent(-1))
	unused := func() int {
		descriptor, err := syscall.Open("/dev/null", syscall.O_RDONLY, 0)
		if err != nil {
			t.Fatal(err)
		}
		defer syscall.Close(descriptor)
		return descriptor
	}
	agent := NewAgent(filepath.Join(scratch(t), "nothing"))
	const attempts = 20
	before := unused()
	for range attempts {
		if err := agent.CopyOut(t.Context(), "/etc", t.TempDir()); !errors.Is(err, ErrNotConnected) {
			t.Error(err)
		}
	}
	if after := unused(); after >= before+attempts {
		t.Errorf("%d files are still open", after-before)
	}
}

func TestTheSizeOfACopyIsLimited(t *testing.T) {
	const root = `{"path":[],"kind":"directory","mode":493}`
	const empty = `{"path":["x"],"kind":"file","mode":420}`
	const file = `{"path":[],"kind":"file","mode":420}`
	for _, each := range []struct {
		limit    ByteSize
		messages []string
		isLarge  bool
	}{
		{5, []string{file, "123", "45"}, false},
		{4, []string{file, "123", "45"}, true},
		{8 * KiB, []string{root, empty, empty}, false},
		// Each file counts, even if it replaces the previous one.
		{8 * KiB, []string{root, empty, empty, empty}, true},
	} {
		agent, target := fakeAgent(t, send(each.messages...)), filepath.Join(scratch(t), "copy")
		WithMaxCopySize(each.limit)(agent)
		err := agent.CopyOut(t.Context(), "/srv/site", target)
		if each.isLarge != errors.Is(err, ErrGuestDataTooLarge) || !each.isLarge && err != nil {
			t.Errorf("limit %v: got %v", each.limit, err)
		}
	}
}

func TestAGuestWritesNowhereElse(t *testing.T) {
	const root = `{"path":[],"kind":"directory","mode":493}`
	for name, messages := range map[string][]string{
		"up":      {root, `{"path":["..","x"],"kind":"file","mode":420}`, "x"},
		"slash":   {root, `{"path":["../x"],"kind":"file","mode":420}`, "x"},
		"no name": {root, `{"path":[""],"kind":"file","mode":420}`, "x"},
		"no tree": {`{"path":["x"],"kind":"file","mode":420}`, "x"},
		"no file": {root, "x"},
		"no kind": {root, `{"path":["x"],"kind":"device","mode":420}`},
		"far link": {root, `{"path":["l"],"kind":"link","target":"OUT"}`,
			`{"path":["l","x"],"kind":"file","mode":420}`, "x"},
		"up link": {root, `{"path":["l"],"kind":"link","target":".."}`,
			`{"path":["l","x"],"kind":"file","mode":420}`, "x"},
		"root link": {`{"path":[],"kind":"link","target":"OUT","mode":511}`,
			`{"path":["x"],"kind":"file","mode":420}`, "x"},
		"only a link":   {`{"path":[],"kind":"link","target":"OUT","mode":511}`},
		"replaced root": {root, `{"path":[],"kind":"link","target":"OUT","mode":511}`},
	} {
		outside, inside := scratch(t), scratch(t)
		for index := range messages {
			messages[index] = strings.ReplaceAll(messages[index], "OUT", outside)
		}
		err := fakeAgent(t, send(messages...)).CopyOut(t.Context(), "/srv/site", inside)
		if err == nil {
			t.Errorf("%s: the copy succeeded", name)
		}
		if names := directoryNames(t, outside); names != "" {
			t.Errorf("%s: unexpected files %s", name, names)
		}
		if names := directoryNames(t, inside); names != "site" && names != "" {
			t.Errorf("%s: unexpected files %s", name, names)
		}
	}
}
