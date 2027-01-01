package kiln

import (
	"bufio"
	"context"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"os"
	"os/exec"
	"os/signal"
	"path/filepath"
	"slices"
	"strings"
	"sync/atomic"
	"syscall"
	"testing"
	"time"
)

const notFound = `{"type":"https://x/errors.md#kiln-e0302","title":"There is no such VM",` +
	`"status":404,"code":"KILN-E0302","detail":"There is no VM ` + "`web`" + `.","fix":"Look."}`

func TestRunSendsTheSpecAndReturnsTheVM(t *testing.T) {
	client, requests := fakeKiln(t, func(fakeRequest) (int, string) {
		return http.StatusCreated, vmDocument("[]")
	})
	vm, err := client.Run(t.Context(), Spec{
		Boot:   Boot{Kernel: "/vmlinux"},
		Memory: Memory{Size: 128 * MiB},
		Disks:  []Disk{{Path: "/root.ext4", ReadOnly: true}},
		Vsock:  &Vsock{Socket: "/v", HostPorts: map[uint32]string{80: "/w"}},
	})
	if err != nil {
		t.Fatal(err)
	}
	if vm.Name != "web" || vm.State != StateRunning || vm.Spec.Memory.Size != 128*MiB {
		t.Errorf("got %+v", vm)
	}
	request := requests()[0]
	if request.line != "POST /v1/vms" || request.header.Get("Content-Type") != "application/json" {
		t.Errorf("got %s %v", request.line, request.header)
	}
	expectJSON(t, request.body, `{"start":true,"spec":{"boot":{"kernel":"/vmlinux"},
		"memory":{"size":"128MiB"},"disks":[{"path":"/root.ext4","read_only":true}],
		"vsock":{"socket":"/v","host_ports":{"80":"/w"}}}}`)
}

func TestRequestsBelongToATrace(t *testing.T) {
	const span = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"
	client, requests := fakeKiln(t, func(fakeRequest) (int, string) { return 404, notFound })
	traced := client.WithTraceContext(span)
	for _, client := range []*Client{traced, client, traced.WithTraceContext(span + "\r\nX: y")} {
		client.Pause(t.Context(), "web")
	}
	var sent []string
	for _, request := range requests() {
		sent = append(sent, request.header.Get("Traceparent"))
	}
	if !slices.Equal(sent, []string{span, "", ""}) {
		t.Errorf("got %q", sent)
	}
}

func TestANameIsOnePartOfThePath(t *testing.T) {
	client, requests := fakeKiln(t, func(fakeRequest) (int, string) { return 404, notFound })
	_, err := client.Stop(t.Context(), "../a b?c")
	if !errors.Is(err, ErrVMNotFound) {
		t.Error(err)
	}
	if line := requests()[0].line; line != "POST /v1/vms/..%2Fa%20b%3Fc/stop" {
		t.Error(line)
	}
}

func TestTheIDOfADeviceIsOnePartOfThePath(t *testing.T) {
	client, requests := fakeKiln(t, func(fakeRequest) (int, string) { return 404, notFound })
	if err := client.RemoveShare(t.Context(), "web", "../a b?c"); !errors.Is(err, ErrVMNotFound) {
		t.Error(err)
	}
	if line := requests()[0].line; line != "DELETE /v1/vms/web/shares/..%2Fa%20b%3Fc" {
		t.Error(line)
	}
}

func TestAProblemHasItsCodeAndItsFix(t *testing.T) {
	client, _ := fakeKiln(t, func(fakeRequest) (int, string) { return 404, notFound })
	err := fmt.Errorf("while testing: %w", client.Delete(t.Context(), "web"))
	if !errors.Is(err, ErrVMNotFound) || errors.Is(err, ErrVMExists) {
		t.Error(err)
	}
	var problem *Error
	if !errors.As(err, &problem) || problem.Status != 404 || problem.Fix != "Look." {
		t.Errorf("got %+v", problem)
	}
	want := "while testing: kiln: There is no VM `web`. (Look.) [KILN-E0302]"
	if err.Error() != want {
		t.Errorf("got %s", err)
	}
}

func TestErrorsWithoutAnAnswerCanBeToldApart(t *testing.T) {
	nobody := NewClient(filepath.Join(scratch(t), "nothing"))
	silent, _ := fakeKiln(t, func(fakeRequest) (int, string) { return 0, "" })
	other, _ := fakeKiln(t, func(fakeRequest) (int, string) { return 200, "<html>" })
	endless, _ := fakeKiln(t, func(fakeRequest) (int, string) {
		return 200, strings.Repeat(" ", maxResponseSize+1)
	})
	for want, client := range map[error]*Client{
		ErrNotConnected: nobody, ErrInterrupted: silent, ErrInvalidResponse: other,
	} {
		if _, err := client.VM(t.Context(), "web"); !errors.Is(err, want) {
			t.Errorf("got %v, want %v", err, want)
		}
	}
	if _, err := endless.VM(t.Context(), "web"); !errors.Is(err, ErrInvalidResponse) {
		t.Error(err)
	}
}

func TestARefusalArrivesAlthoughTheRequestWasNotRead(t *testing.T) {
	var attempts atomic.Int32
	client := NewClient(serveConnections(t, func(conn *net.UnixConn) {
		attempts.Add(1)
		conn.Read(make([]byte, 1024))
		io.WriteString(conn, refusal)
	}))
	// The response and the failed write arrive in any order.
	for attempt := range int32(100) {
		if _, err := client.Create(t.Context(), largeSpec()); !errors.Is(err, ErrRequestTooLarge) {
			t.Fatal(err)
		}
		if sent := attempts.Load() - attempt; sent != 1 {
			t.Fatalf("the request was sent %d times", sent)
		}
	}
	// Without a response, Kiln may have handled the request or not.
	client = NewClient(serveConnections(t, func(conn *net.UnixConn) {
		conn.Read(make([]byte, 1024))
	}))
	if _, err := client.Create(t.Context(), largeSpec()); !errors.Is(err, ErrInterrupted) {
		t.Error(err)
	}
}

func TestAnUnreadRequestEndsWithItsContext(t *testing.T) {
	isOver := make(chan struct{})
	client := NewClient(serveConnections(t, func(*net.UnixConn) { <-isOver }))
	defer close(isOver)
	ctx, cancel := context.WithTimeout(t.Context(), 50*time.Millisecond)
	defer cancel()
	if _, err := client.Create(ctx, largeSpec()); !errors.Is(err, context.DeadlineExceeded) {
		t.Error(err)
	}
}

func TestARequestEndsWithItsContext(t *testing.T) {
	reason := errors.New("enough")
	ctx, cancel := context.WithCancelCause(t.Context())
	client, _ := fakeKiln(t, func(fakeRequest) (int, string) {
		cancel(reason)
		time.Sleep(20 * time.Millisecond)
		return 0, ""
	})
	if _, err := client.VM(ctx, "web"); !errors.Is(err, reason) {
		t.Error(err)
	}
}

func TestAnUnexpectedUpgradeIsAnInvalidResponse(t *testing.T) {
	socket := serveConnections(t, func(conn *net.UnixConn) {
		if _, ok := readFakeRequest(t, conn); !ok {
			return
		}
		io.WriteString(conn, "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: x\r\n\r\n")
		// The connection stays open and silent until the client closes it.
		io.Copy(io.Discard, conn)
	})
	client := NewClient(socket)
	ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
	defer cancel()
	if _, err := client.VM(ctx, "web"); !errors.Is(err, ErrInvalidResponse) {
		t.Errorf("got %v", err)
	}
	for _, err := range client.Events(ctx, "web", 0) {
		if !errors.Is(err, ErrInvalidResponse) {
			t.Errorf("got %v", err)
		}
	}
}

func TestAnIncompleteEventIsTheEndOfTheEvents(t *testing.T) {
	client, _ := fakeKiln(t, func(fakeRequest) (int, string) {
		// The process ended within the second event.
		return 200, `data: {"id":5,"type":"started"}` + "\n\n" + `data: {"id":6,"ty`
	})
	var seen []uint64
	for event, err := range client.Events(t.Context(), "web", 0) {
		if err != nil {
			t.Fatal(err)
		}
		seen = append(seen, event.ID)
	}
	if !slices.Equal(seen, []uint64{5}) {
		t.Errorf("got %v", seen)
	}
}

func TestAnIncompleteChunkInterruptsTheEvents(t *testing.T) {
	socket := serveConnections(t, func(conn *net.UnixConn) {
		if _, ok := readFakeRequest(t, conn); ok {
			io.WriteString(conn, "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\n: a\n\r\n")
		}
	})
	var last error
	for _, err := range NewClient(socket).Events(t.Context(), "web", 0) {
		last = err
	}
	if !errors.Is(last, ErrInterrupted) {
		t.Errorf("got %v", last)
	}
}

func TestEventsEndWithTheConnection(t *testing.T) {
	client, requests := fakeKiln(t, func(fakeRequest) (int, string) {
		return 200, ": hello\n\n" +
			`id: 5` + "\n" + `data: {"id":5,"time":"2026-12-23T01:02:03Z","type":"new-kind"}` + "\n\n" +
			`data:{"id":6,"time":"2026-12-23T01:02:03Z","type":"snapshot-progress",` +
			`"snapshot":"a1","written":"1GiB","size":"4GiB"}` + "\n\n" +
			`data:{"id":7,"time":"2026-12-23T01:02:03Z","type":"stopped",` +
			`"stop":{"reason":"crashed"}}` + "\n\n"
	})
	var seen []string
	for event, err := range client.Events(t.Context(), "web", 4) {
		if err != nil {
			t.Fatal(err)
		}
		seen = append(seen, fmt.Sprint(event.ID, event.Type))
		if event.Type == EventSnapshotProgress &&
			(event.Snapshot != "a1" || event.Written != GiB || event.Size != 4*GiB) {
			t.Errorf("got %+v", event)
		}
	}
	if got := strings.Join(seen, " "); got != "5new-kind 6snapshot-progress 7stopped" {
		t.Error(got)
	}
	request := requests()[0]
	if request.line != "GET /v1/vms/web/events" || request.header.Get("Last-Event-ID") != "4" {
		t.Errorf("got %s %v", request.line, request.header)
	}
}

func TestWaitReturnsHowTheVMEnded(t *testing.T) {
	stopped := `data: {"id":3,"time":"2026-12-23T01:02:03Z","type":"stopped",` +
		`"stop":{"reason":"powered-off"}}` + "\n\n"
	client, _ := fakeKiln(t, func(request fakeRequest) (int, string) {
		if strings.HasSuffix(request.line, "/events") {
			return 200, stopped
		}
		return 200, `{"name":"web","state":"stopped","stop":{"reason":"powered-off"}}`
	})
	stop, err := client.Wait(t.Context(), "web")
	if err != nil || stop.Reason != StopPoweredOff {
		t.Errorf("got %+v, %v", stop, err)
	}
}

func TestWaitToleratesTheEndOfTheProcess(t *testing.T) {
	stopped := `data: {"id":3,"time":"2026-12-23T01:02:03Z","type":"stopped",` +
		`"stop":{"reason":"powered-off"}}` + "\n\n"
	for lostCount, want := range map[int]StopReason{1: StopCrashed, 2: StopPoweredOff} {
		client, _ := fakeKiln(t, func(request fakeRequest) (int, string) {
			if strings.HasSuffix(request.line, "/events") {
				return 200, stopped
			}
			if lostCount > 0 {
				lostCount--
				return 0, ""
			}
			return 200, `{"name":"web","state":"stopped","stop":{"reason":"crashed"}}`
		})
		stop, err := client.Wait(t.Context(), "web")
		if err != nil || stop.Reason != want {
			t.Errorf("got %+v, %v, want %s", stop, err, want)
		}
	}
}

func TestTheConsoleGoesBothWays(t *testing.T) {
	socket := serveConnections(t, func(conn *net.UnixConn) {
		request, _ := readFakeRequest(t, conn)
		if request.header.Get("Upgrade") != "kiln-console" {
			t.Errorf("got %v", request.header)
		}
		io.WriteString(conn, "HTTP/1.1 101 Switching Protocols\r\nConnection: upgrade\r\n"+
			"Upgrade: kiln-console\r\n\r\nlogin: ")
		input := make([]byte, 5)
		io.ReadFull(conn, input)
		io.WriteString(conn, string(input))
	})
	console, err := NewClient(socket).Console(t.Context(), "web")
	if err != nil {
		t.Fatal(err)
	}
	defer console.Close()
	io.WriteString(console, "root\n")
	if output, err := io.ReadAll(console); err != nil || string(output) != "login: root\n" {
		t.Errorf("got %q, %v", output, err)
	}
	// Only a request ignores that Kiln has closed the connection.
	if _, err := io.WriteString(console, "lost\n"); !isEndedByPeer(err) {
		t.Errorf("got %v", err)
	}
}

func TestByteSizesAreText(t *testing.T) {
	for text, size := range map[string]ByteSize{
		"0B": 0, "1B": 1, "1025B": 1025, "4KiB": 4 * KiB, "1536MiB": 1536 * MiB, "2TiB": 2 * TiB,
	} {
		var parsed ByteSize
		if err := parsed.UnmarshalText([]byte(text)); err != nil || parsed != size {
			t.Errorf("%s: got %d, %v", text, parsed, err)
		}
		if size.String() != text {
			t.Errorf("got %s, want %s", size, text)
		}
	}
	for _, text := range []string{"", "MiB", "-1B", "1", "1MB", "1.5GiB", "16777216TiB"} {
		if err := new(ByteSize).UnmarshalText([]byte(text)); err == nil {
			t.Errorf("%q was parsed as a size", text)
		}
	}
}

// TestMain runs this program as a fake Kiln process if a test launches it as
// one.
func TestMain(m *testing.M) {
	switch os.Getenv("KILN_FAKE") {
	case "serve":
		serveFakeAPI()
	case "slow":
		// Two concurrent launches thus find the socket free.
		time.Sleep(100 * time.Millisecond)
		serveFakeAPI()
	case "old":
		fmt.Fprintln(os.Stderr, "error: unexpected argument '--launch-id'")
		os.Exit(2)
	case "stubborn":
		// The test sees that the process received the signal before its end.
		signals := make(chan os.Signal, 1)
		signal.Notify(signals, syscall.SIGTERM)
		fmt.Println("ready")
		<-signals
		fmt.Println("asked to end")
		time.Sleep(time.Minute)
	case "networks":
		sendNetworks()
	case "fail":
		fmt.Fprintln(os.Stderr, "error: no KVM")
		os.Exit(1)
	}
	os.Exit(m.Run())
}

// serveFakeAPI answers requests for the version, and exits after the first other
// request. Like Kiln, it waits for a socket in use for a short time. With the
// variable KILN_FAKE_VM, it also reports the VM with this name, and exits after
// its deletion.
func serveFakeAPI() {
	var socket, id string
	for _, argument := range os.Args {
		if value, isSocket := strings.CutPrefix(argument, "--socket="); isSocket {
			socket = value
		} else if value, isID := strings.CutPrefix(argument, "--launch-id="); isID {
			id = value
		}
	}
	started := time.Now()
	listener, err := net.Listen("unix", socket)
	for ; err != nil; listener, err = net.Listen("unix", socket) {
		if time.Since(started) > 200*time.Millisecond {
			fmt.Fprintln(os.Stderr, "error:", err)
			os.Exit(1)
		}
		time.Sleep(time.Millisecond)
	}
	// An aborted test leaves no process behind for long.
	time.AfterFunc(time.Minute, func() { os.Exit(4) })
	name, hasVM := os.LookupEnv("KILN_FAKE_VM")
	vms := `{"vms":[]}`
	if name != "" {
		vms = fmt.Sprintf(`{"vms":[{"name":%q,"process":{"id":%d}}]}`, name, os.Getpid())
	}
	for {
		conn, err := listener.Accept()
		if err != nil {
			panic(err)
		}
		request, err := http.ReadRequest(bufio.NewReader(conn))
		switch {
		case errors.Is(err, io.EOF):
			// A connection without a request does not count.
		case err == nil && request.URL.Path == "/v1/version":
			writeAnswer(conn, 200, `{"version":"1.2.3","launch_id":"`+id+`"}`)
		case err != nil || !hasVM:
			os.Exit(3)
		case request.Method == http.MethodDelete && request.URL.Path == "/v1/vms/"+name:
			writeAnswer(conn, 200, "{}")
			os.Exit(0)
		default:
			writeAnswer(conn, 200, vms)
		}
		conn.Close()
	}
}

func fakeCommand(kind string) *exec.Cmd {
	command := exec.Command(os.Args[0])
	command.Env = append(os.Environ(), "KILN_FAKE="+kind)
	return command
}

func TestLaunchReturnsOnceKilnServes(t *testing.T) {
	socket := filepath.Join(scratch(t), "api.sock")
	process, err := Launch(t.Context(), fakeCommand("serve"), socket)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := Launch(t.Context(), fakeCommand("serve"), socket); !errors.Is(err, ErrSocketInUse) {
		t.Error(err)
	}
	if _, err := process.VMs(t.Context()); !errors.Is(err, ErrInterrupted) {
		t.Error(err)
	}
	var exit *exec.ExitError
	if err := process.Exited(t.Context()); !errors.As(err, &exit) || exit.ExitCode() != 3 {
		t.Error(err)
	}
}

func TestOneOfTwoConcurrentLaunchesFails(t *testing.T) {
	socket := filepath.Join(scratch(t), "api.sock")
	type result struct {
		process *Process
		err     error
	}
	results := make(chan result, 2)
	for range 2 {
		go func() {
			process, err := Launch(t.Context(), fakeCommand("slow"), socket)
			results <- result{process, err}
		}()
	}
	first, second := <-results, <-results
	if first.err != nil {
		first, second = second, first
	}
	if first.err != nil {
		t.Fatal(first.err, second.err)
	}
	defer first.process.Kill()
	if !errors.Is(second.err, ErrSocketInUse) {
		t.Errorf("got %v", second.err)
	}
	if second.process != nil {
		second.process.Kill()
	}
}

func TestKillAlsoEndsKilnBehindAWrapper(t *testing.T) {
	for _, test := range []struct{ script, vm string }{
		// A shell does not pass a signal on. Without a VM, the wrapper must do so.
		{`"$0" "$@" & wait`, "web"},
		{`trap 'kill $!' TERM; "$0" "$@" & wait; wait`, ""},
		{`exec "$0" "$@"`, "web"},
	} {
		socket := filepath.Join(scratch(t), "api.sock")
		command := exec.Command("/bin/sh", "-c", test.script, os.Args[0])
		command.Env = append(os.Environ(), "KILN_FAKE=serve", "KILN_FAKE_VM="+test.vm)
		process, err := Launch(t.Context(), command, socket)
		if err != nil {
			t.Fatal(test.script, err)
		}
		if vms, err := process.VMs(t.Context()); err != nil || (len(vms) == 0) != (test.vm == "") {
			t.Error(test.script, vms, err)
		}
		if err := process.Kill(); err != nil {
			t.Error(test.script, err)
		}
		ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
		if err := process.Exited(ctx); errors.Is(err, context.DeadlineExceeded) {
			t.Error(test.script, err)
		}
		cancel()
		if serves(socket) {
			t.Error(test.script, "Kiln still serves")
		}
	}
}

func TestLaunchFailsWithAnOldProgram(t *testing.T) {
	_, err := Launch(t.Context(), fakeCommand("old"), filepath.Join(scratch(t), "api.sock"))
	if err == nil || !strings.Contains(err.Error(), "the version of this package or a later one") ||
		!strings.Contains(err.Error(), "unexpected argument") {
		t.Errorf("got %v", err)
	}
}

// The process behind a wrapper, such as sudo, would otherwise remain and serve at
// the socket.
func TestACancelledLaunchAsksTheProcessToEnd(t *testing.T) {
	reader, writer, err := os.Pipe()
	if err != nil {
		t.Fatal(err)
	}
	defer reader.Close()
	command := fakeCommand("stubborn")
	command.Stdout = writer
	ctx, cancel := context.WithCancel(t.Context())
	failed := make(chan error, 1)
	go func() {
		_, err := Launch(ctx, command, filepath.Join(scratch(t), "api.sock"))
		failed <- err
		writer.Close()
	}()
	output := bufio.NewReader(reader)
	if line, err := output.ReadString('\n'); line != "ready\n" {
		t.Fatal(line, err)
	}
	cancel()
	if err := <-failed; !errors.Is(err, context.Canceled) {
		t.Errorf("got %v", err)
	}
	if line, err := output.ReadString('\n'); line != "asked to end\n" {
		t.Error(line, err)
	}
}

func TestLaunchWaitsForTheSocketOfAKilledProcess(t *testing.T) {
	socket := filepath.Join(scratch(t), "api.sock")
	listener, err := net.Listen("unix", socket)
	if err != nil {
		t.Fatal(err)
	}
	listener.(*net.UnixListener).SetUnlinkOnClose(false)
	time.AfterFunc(100*time.Millisecond, func() { listener.Close() })
	_, err = Launch(t.Context(), exec.Command("/nothing"), socket)
	if err == nil || errors.Is(err, ErrSocketInUse) {
		t.Errorf("got %v", err)
	}
}

func TestASocketCanBeginWithAHyphen(t *testing.T) {
	command := exec.Command("/nothing")
	if _, err := Launch(t.Context(), command, "-web.sock"); err == nil {
		t.Error("the program does not exist")
	}
	want := []string{"/nothing", "serve", "--socket=-web.sock"}
	if !slices.Equal(command.Args[:len(command.Args)-1], want) {
		t.Errorf("got %q", command.Args)
	}
}

func TestLaunchSaysWhatWentWrong(t *testing.T) {
	socket := filepath.Join(scratch(t), "api.sock")
	_, err := Launch(t.Context(), fakeCommand("fail"), socket)
	if err == nil || !strings.HasSuffix(err.Error(), "exit status 1: error: no KVM") {
		t.Error(err)
	}
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	if _, err := Launch(ctx, fakeCommand("serve"), socket); !errors.Is(err, context.Canceled) {
		t.Error(err)
	}
}

func TestMetricsAreText(t *testing.T) {
	client, requests := fakeKiln(t, func(fakeRequest) (int, string) {
		return 200, "kiln_vm_vcpus 2\n"
	})
	text, err := client.Metrics(t.Context())
	if err != nil || text != "kiln_vm_vcpus 2\n" {
		t.Error(text, err)
	}
	if line := requests()[0].line; line != "GET /v1/metrics" {
		t.Error(line)
	}
}
