package labtests

import (
	"bufio"
	"bytes"
	"context"
	"errors"
	"io"
	"os"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/konradasb/kiln/sdk/go"
)

func TestAVMLivesThroughItsLife(t *testing.T) {
	h := newHost(t)
	vmm := h.launch("web")
	version, err := vmm.Version(h.ctx)
	h.check(err)
	if !version.Has(kiln.FeatureFork) || version.Has("nothing") {
		t.Errorf("got %+v", version)
	}
	_, err = vmm.VM(h.ctx, "web")
	if !errors.Is(err, kiln.ErrVMNotFound) {
		t.Error(err)
	}
	_, err = vmm.Create(h.ctx, kiln.Spec{Boot: kiln.Boot{Kernel: "vmlinux"}})
	var problem *kiln.Error
	if !errors.As(err, &problem) || problem.Pointer == "" || problem.Status != 422 {
		t.Errorf("got %v", err)
	}

	vm, err := vmm.Create(h.ctx, h.spec("web", "exec busybox sleep 1000"))
	h.check(err)
	if vm.State != kiln.StateCreated || vm.Spec.CPU.Count != 1 || vm.Spec.Disks[0].ID != "disk0" ||
		vm.Process.ID != vmm.PID() {
		t.Errorf("got %+v", vm)
	}
	for _, step := range []struct {
		act   func() (*kiln.VM, error)
		state kiln.State
	}{
		{func() (*kiln.VM, error) { return vmm.Start(h.ctx, "web") }, kiln.StateRunning},
		{func() (*kiln.VM, error) { return vmm.Pause(h.ctx, "web") }, kiln.StatePaused},
		{func() (*kiln.VM, error) { return vmm.Resume(h.ctx, "web") }, kiln.StateRunning},
		{func() (*kiln.VM, error) { return vmm.Stop(h.ctx, "web") }, kiln.StateStopped},
	} {
		vm, err := step.act()
		h.check(err)
		if vm.State != step.state {
			t.Errorf("got the state %s, want %s", vm.State, step.state)
		}
	}
	stop, err := vmm.Wait(h.ctx, "web")
	h.check(err)
	if stop.Reason != kiln.StopKilled {
		t.Errorf("got %+v", stop)
	}

	// The event stream ends with the VM, and the process exits.
	var events []string
	for event, err := range vmm.Events(h.ctx, "web", 0) {
		h.check(err)
		events = append(events, string(event.Type))
		if event.Type == kiln.EventStopped {
			h.check(vmm.Delete(h.ctx, "web"))
		}
	}
	if got := strings.Join(events, " "); got != "created started paused resumed stopped" {
		t.Error(got)
	}
	h.check(vmm.Exited(h.ctx))
	if _, err := vmm.VMs(h.ctx); !errors.Is(err, kiln.ErrNotConnected) {
		t.Error(err)
	}
}

func TestTheConsoleReachesTheGuest(t *testing.T) {
	h := newHost(t)
	vmm := h.launch("web")
	_, err := vmm.Run(h.ctx, h.spec("web", "while read line; do echo got $line; done"))
	h.check(err)
	console, err := vmm.Console(h.ctx, "web")
	h.check(err)
	context.AfterFunc(h.ctx, func() { console.Close() })
	go func() {
		// Input is lost until the guest has loaded the serial driver.
		for h.ctx.Err() == nil {
			_, _ = io.WriteString(console, "hello\n")
			time.Sleep(50 * time.Millisecond)
		}
	}()
	for lines := bufio.NewScanner(console); lines.Scan(); {
		if strings.TrimSpace(lines.Text()) == "got hello" {
			return
		}
	}
	t.Error("the guest did not answer")
}

func TestADebuggerStopsTheGuest(t *testing.T) {
	h := newHost(t)
	vmm := h.launch("web")
	_, err := vmm.Run(h.ctx, h.spec("web", startAgent))
	h.check(err)
	h.check(h.agent("web").Ready(h.ctx))
	debugger, err := vmm.Debugger(h.ctx, "web")
	h.check(err)
	defer debugger.Close()
	h.check(debugger.SetDeadline(time.Now().Add(patience)))
	if _, err := vmm.Debugger(h.ctx, "web"); !errors.Is(err, kiln.ErrDebuggerAttached) {
		t.Error(err)
	}
	// The packet asks for the reason of the stop, which is a trap of the first vCPU.
	_, err = io.WriteString(debugger, "$?#3f")
	h.check(err)
	want := "+$T05thread:1;"
	reply := make([]byte, len(want))
	_, err = io.ReadFull(debugger, reply)
	h.check(err)
	if string(reply) != want {
		t.Errorf("got %q", reply)
	}
	// The guest continues without a debugger.
	h.check(debugger.Close())
	h.check(h.agent("web").Command("true").Run(h.ctx))
}

func TestCommandsRunInTheGuest(t *testing.T) {
	h := newHost(t)
	_, err := h.launch("web").Run(h.ctx, h.spec("web", startAgent))
	h.check(err)
	agent := h.agent("web")
	h.check(agent.Ready(h.ctx))

	command := agent.Command("sh", "-c", "cat; echo $COLOR; pwd; echo oops >&2; exit 4")
	command.Stdin = strings.NewReader("input ")
	command.Env = map[string]string{"COLOR": "blue"}
	command.Dir = "/tmp"
	output, err := command.Output(h.ctx)
	var exit *kiln.ExitError
	if !errors.As(err, &exit) || exit.Code != 4 || string(exit.Stderr) != "oops\n" {
		t.Errorf("got %+v", err)
	}
	if string(output) != "input blue\n/tmp\n" {
		t.Errorf("got %q", output)
	}
	if err := agent.Command("nothing").Run(h.ctx); !errors.Is(err, os.ErrNotExist) {
		t.Error(err)
	}

	sleep := agent.Command("sleep", "1000")
	h.check(sleep.Start(h.ctx))
	h.check(sleep.Signal(syscall.SIGTERM))
	if err := sleep.Wait(); !errors.As(err, &exit) || exit.Signal != int(syscall.SIGTERM) {
		t.Error(err)
	}
	terminal := agent.Command("busybox", "stty", "size")
	terminal.Terminal = &kiln.TerminalSize{Rows: 33, Columns: 99}
	output, err = terminal.Output(h.ctx)
	if err != nil || strings.TrimSpace(string(output)) != "33 99" {
		t.Errorf("got %q, %v", output, err)
	}
}

func TestAServerInTheGuestIsReachable(t *testing.T) {
	h := newHost(t)
	servers := "busybox ip link set lo up; " +
		"busybox nc -lk -s 127.0.0.1 -p 7001 -e busybox wc -c & " +
		"busybox nc -lk -s 127.0.0.1 -p 7002 -e busybox cat & " + startAgent
	_, err := h.launch("web").Run(h.ctx, h.spec("web", servers))
	h.check(err)
	input := bytes.Repeat([]byte("0123456789abcdef"), 500_000)
	for port, want := range map[uint16]string{7001: "8000000\n", 7002: string(input)} {
		conn, err := h.agent("web").Dial(h.ctx, port)
		h.check(err)
		go func() {
			if _, err := conn.Write(input); err != nil {
				t.Error(err)
			}
			if err := conn.CloseWrite(); err != nil {
				t.Error(err)
			}
		}()
		output, err := io.ReadAll(conn)
		if string(output) != want || err != nil {
			t.Errorf("port %d: got %d bytes, %v", port, len(output), err)
		}
		h.check(conn.Close())
	}
}

func TestATreeGoesInAndOut(t *testing.T) {
	h := newHost(t)
	_, err := h.launch("web").Run(h.ctx, h.spec("web", startAgent))
	h.check(err)
	h.check(os.MkdirAll(h.path("site/a"), 0o755))
	large := strings.Repeat("0123456789abcdef", 100_000)
	h.check(os.WriteFile(h.path("site/a/large"), []byte(large), 0o640))
	h.check(os.Symlink("a/large", h.path("site/link")))
	h.check(h.agent("web").CopyIn(h.ctx, h.path("site"), "/tmp"))
	h.expect("web", "busybox readlink /tmp/site/link; busybox wc -c < /tmp/site/link; "+
		"busybox stat -c %a /tmp/site/a/large", "a/large\n1600000\n640\n")
	h.check(h.agent("web").WriteFile(h.ctx, "/tmp/site/a/large", []byte("new"), 0o600))
	h.expect("web", "cat /tmp/site/a/large", "new")
	if err := h.agent("web").WriteFile(h.ctx, "/tmp/site", nil, 0o600); err == nil {
		t.Error("a file replaced a directory")
	}
	h.check(h.agent("web").WriteFile(h.ctx, "/tmp/site/a/large", []byte(large), 0o640))
	h.check(h.agent("web").CopyOut(h.ctx, "/tmp/site", h.path("copy")))
	content, err := os.ReadFile(h.path("copy/link"))
	if err != nil || string(content) != large {
		t.Errorf("got %d bytes, %v", len(content), err)
	}
	if info, err := os.Stat(filepath.Join(h.path("copy"), "a/large")); err != nil ||
		info.Mode() != 0o640 {
		t.Errorf("got %v, %v", info, err)
	}
}
