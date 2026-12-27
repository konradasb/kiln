// Package labtests tests the Go package with a real Kiln process and real
// guests.
//
// The tests require KVM and the files that "cargo xtask test" installs on a
// lab host. They are skipped elsewhere.
package labtests

import (
	"context"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"testing"
	"time"

	"github.com/konradasb/kiln/sdk/go"
)

// patience is the maximum duration of a test.
const patience = 60 * time.Second

// kernelFile and rootDiskFile are the paths of the guest files in the lab
// directory. The build of an architecture has only the files of that
// architecture.
var (
	kernelFile = map[string]string{
		"amd64": "guest/vmlinux-x86_64",
		"arm64": "guest/Image-aarch64",
	}[runtime.GOARCH]
	rootDiskFile = map[string]string{
		"amd64": "guest/rootfs-x86_64.ext4",
		"arm64": "guest/rootfs-aarch64.ext4",
	}[runtime.GOARCH]
)

// startAgent is a guest script that only runs the agent.
const startAgent = "busybox mount -t devtmpfs none /dev; busybox mkdir /dev/pts; " +
	"busybox mount -t devpts none /dev/pts; busybox mount -t proc none /proc; " +
	"busybox mount -t tmpfs none /tmp; echo READY; exec kiln-agent"

// host is a directory for the VMs of a test, with their boot files.
type host struct {
	*testing.T
	lab       string
	directory string
	ctx       context.Context
}

func newHost(t *testing.T) host {
	t.Helper()
	lab := os.Getenv("KILN_LAB_DIRECTORY")
	if lab == "" {
		t.Skip("needs a lab host")
	}
	directory, err := os.MkdirTemp("", "kiln-go")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { os.RemoveAll(directory) })
	ctx, cancel := context.WithTimeout(t.Context(), patience)
	t.Cleanup(cancel)
	return host{T: t, lab: lab, directory: directory, ctx: ctx}
}

// check ends the test after an error.
func (h host) check(err error) {
	h.Helper()
	if err != nil {
		h.Fatal(err)
	}
}

// path returns the path of a file of this test.
func (h host) path(name string) string {
	return filepath.Join(h.directory, name)
}

// launch starts a Kiln process whose guest writes its console to a file.
func (h host) launch(name string) *kiln.Process {
	h.Helper()
	output, err := os.Create(h.path(name + ".log"))
	h.check(err)
	defer output.Close()
	command := exec.Command(filepath.Join(h.lab, "programs/kiln"))
	command.Stdout, command.Stderr = output, output
	h.Cleanup(func() {
		if said, err := os.ReadFile(output.Name()); h.Failed() && err == nil {
			h.Logf("the Kiln of %s ended with %v, and said:\n%s", name, command.ProcessState, said)
		}
	})
	process, err := kiln.Launch(h.ctx, command, h.path(name+".sock"))
	h.check(err)
	h.Cleanup(func() {
		_ = process.Kill()
		_ = process.Exited(context.Background())
	})
	return process
}

// spec describes a VM whose guest runs a script.
func (h host) spec(name, script string) kiln.Spec {
	return kiln.Spec{
		Name: name,
		Boot: kiln.Boot{
			Kernel:         filepath.Join(h.lab, kernelFile),
			ExtraArguments: `init=/bin/sh -- -c "` + script + `"`,
		},
		Memory: kiln.Memory{Size: 128 * kiln.MiB},
		Disks: []kiln.Disk{{
			Path: filepath.Join(h.lab, rootDiskFile), ReadOnly: true,
		}},
		Vsock: &kiln.Vsock{Socket: h.path(name + ".vsock")},
	}
}

// agent returns the agent in the guest of a VM.
func (h host) agent(name string) *kiln.Agent {
	return kiln.NewAgent(h.path(name+".vsock"), kiln.WithPatience(patience/2))
}

// shell runs a script in a guest, and returns its output.
func (h host) shell(name, script string) string {
	h.Helper()
	return h.shellOf(h.agent(name), name, script)
}

// shellOf runs a script through this agent, and returns its output.
func (h host) shellOf(agent *kiln.Agent, name, script string) string {
	h.Helper()
	output, err := agent.Command("sh", "-c", script).CombinedOutput(h.ctx)
	if err != nil {
		h.Fatalf("%s in %s: %v: %s", script, name, err, output)
	}
	return string(output)
}

// expect fails the test if the output of a script differs.
func (h host) expect(name, script, want string) {
	h.Helper()
	if got := h.shell(name, script); got != want {
		h.Errorf("%s in %s printed %q, and not %q", script, name, got, want)
	}
}

// killLater kills a child of a fork at the end of the test. The process is not
// a child of the test process.
func (h host) killLater(child kiln.ForkedChild) {
	h.Helper()
	h.check(child.Err)
	h.Cleanup(func() { _ = child.Delete(context.Background(), child.Name) })
}
