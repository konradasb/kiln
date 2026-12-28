package labtests

import (
	"context"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"

	"github.com/konradasb/kiln/sdk/go"
)

// The following functions contain the code of the guide in docs/sdk/README.md.
// "cargo xtask generate-sdk-reference" copies each part between the comments "guide:" and
// "end" to the page. TestTheGuideWorks runs the functions in order.

func describe(images, run string) kiln.Spec {
	// guide: spec
	spec := kiln.Spec{
		Name:   "web",
		Boot:   kiln.Boot{Kernel: images + "/vmlinux"},
		Memory: kiln.Memory{Size: 512 * kiln.MiB},
		// The writes of the guest go to an unnamed file in the directory run.
		Disks:     []kiln.Disk{{Path: images + "/rootfs.ext4", TemporaryOverlay: run}},
		Vsock:     &kiln.Vsock{Socket: run + "/web.vsock"},
		Lifecycle: kiln.Lifecycle{Forkable: true},
	}
	// end
	return spec
}

func start(ctx context.Context, run string, spec kiln.Spec) (*kiln.Process, error) {
	// guide: start
	vmm, err := kiln.Launch(ctx, exec.Command("kiln"), run+"/web.sock")
	if err != nil {
		return nil, err
	}
	if _, err := vmm.Run(ctx, spec); err != nil {
		return nil, err
	}
	// end
	return vmm, nil
}

func runCommands(ctx context.Context, run string, vmm *kiln.Process) (string, error) {
	// guide: commands
	agent := vmm.Agent("web")
	release, err := agent.Command("uname", "-r").Output(ctx)
	if err != nil {
		return "", err
	}

	if err := agent.CopyIn(ctx, run+"/job.sh", "/tmp/job.sh"); err != nil {
		return "", err
	}
	if err := agent.Command("sh", "/tmp/job.sh").Run(ctx); err != nil {
		return "", err
	}
	if err := agent.CopyOut(ctx, "/tmp/result", run+"/result"); err != nil {
		return "", err
	}
	// end
	return string(release), nil
}

func saveAndRestore(ctx context.Context, run string, vmm *kiln.Process) (*kiln.Process, error) {
	// guide: snapshot
	if _, err := vmm.Snapshot(ctx, "web", run+"/warm"); err != nil {
		return nil, err
	}

	copied, err := kiln.Launch(ctx, exec.Command("kiln"), run+"/copy.sock")
	if err != nil {
		return nil, err
	}
	_, err = copied.Restore(ctx, run+"/warm", kiln.WithOverrides(kiln.Overrides{
		Name:  "copy",
		Vsock: &kiln.VsockOverrides{Socket: run + "/copy.vsock"},
	}))
	if err != nil {
		return nil, err
	}
	// end
	return copied, nil
}

func fork(ctx context.Context, run string, vmm *kiln.Process) ([]string, error) {
	var outputs []string
	// guide: fork
	var children []kiln.Child
	for _, name := range []string{"job-1", "job-2", "job-3"} {
		children = append(children, kiln.Child{
			Name: name, Socket: run + "/" + name + ".sock", VsockSocket: run + "/" + name + ".vsock",
		})
	}
	forks, err := vmm.Fork(ctx, "web", children)
	if err != nil {
		return nil, err
	}
	for _, child := range forks.Children {
		if child.Err != nil {
			return nil, child.Err
		}
		output, err := child.Agent(child.Name).Command("cat", "/tmp/result").Output(ctx)
		if err != nil {
			return nil, err
		}
		outputs = append(outputs, string(output))
		if err := child.Delete(ctx, child.Name); err != nil {
			return nil, err
		}
	}
	// end
	return outputs, nil
}

func handleErrors(ctx context.Context, vmm *kiln.Process) (string, error) {
	message := ""
	// guide: errors
	_, err := vmm.VM(ctx, "other")
	if !errors.Is(err, kiln.ErrVMNotFound) {
		return "", err
	}
	var problem *kiln.Error
	if errors.As(err, &problem) {
		message = problem.Title + ": " + problem.Detail
	}
	// end
	return message, nil
}

func migrate(ctx context.Context, run, credentials, address string, vmm *kiln.Process) (*kiln.Client, error) {
	// guide: migrate
	destination, err := kiln.NewRemoteClient(address, kiln.Credentials{
		Certificate:   credentials + "/client.pem",
		Key:           credentials + "/client.key",
		HostAuthority: credentials + "/authority.pem",
	})
	if err != nil {
		return nil, err
	}
	overrides := kiln.Overrides{Vsock: &kiln.VsockOverrides{Socket: run + "/moved.vsock"}}
	if _, err := vmm.Migrate(ctx, "web", destination, kiln.WithOverrides(overrides)); err != nil {
		return nil, err
	}
	if err := vmm.Delete(ctx, "web"); err != nil {
		return nil, err
	}
	if err := destination.Agent("web").Command("cat", "/tmp/result").Run(ctx); err != nil {
		return nil, err
	}
	// end
	return destination, nil
}

func TestTheGuideWorks(t *testing.T) {
	h := newHost(t)
	images, run := h.path("images"), h.directory
	h.check(os.Mkdir(images, 0o755))
	h.check(os.Symlink(filepath.Join(h.lab, kernelFile), images+"/vmlinux"))
	h.check(os.Symlink(filepath.Join(h.lab, rootDiskFile), images+"/rootfs.ext4"))
	h.check(os.WriteFile(run+"/job.sh", []byte("echo done >/tmp/result\n"), 0o644))
	t.Setenv("PATH", filepath.Join(h.lab, "programs")+":"+os.Getenv("PATH"))

	spec := describe(images, run)
	spec.Boot.ExtraArguments = h.spec("web", startAgent).Boot.ExtraArguments
	vmm, err := start(h.ctx, run, spec)
	h.check(err)
	h.Cleanup(func() { _ = vmm.Kill() })
	release, err := runCommands(h.ctx, run, vmm)
	h.check(err)
	result, err := os.ReadFile(run + "/result")
	h.check(err)
	if !strings.HasPrefix(release, "6.") || string(result) != "done\n" {
		t.Errorf("the release is %q, and the result %q", release, result)
	}

	copied, err := saveAndRestore(h.ctx, run, vmm)
	h.check(err)
	h.Cleanup(func() { _ = copied.Kill() })
	h.expect("copy", "cat /tmp/result", "done\n")
	outputs, err := fork(h.ctx, run, vmm)
	h.check(err)
	if strings.Join(outputs, "") != "done\ndone\ndone\n" {
		t.Errorf("the children printed %q", outputs)
	}
	message, err := handleErrors(h.ctx, vmm)
	h.check(err)
	if !strings.Contains(message, "other") {
		t.Errorf("the message is %q", message)
	}

	h.launch("moved")
	_, address, wait := h.exposeAt("moved")
	destination, err := migrate(h.ctx, run, run, address, vmm)
	h.check(err)
	h.check(destination.Delete(h.ctx, "web"))
	h.check(wait())
}
