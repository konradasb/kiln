package main

import (
	"context"
	"errors"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"syscall"
	"time"

	"github.com/konradasb/kiln/sdk/go"
)

const (
	// parentName is the name of the parent VM.
	parentName = "parent"

	// networkCard is the ID of the network card, if the VMs have one.
	networkCard = "net0"

	// projectDirectory is the directory of the project in the guest.
	projectDirectory = "/srv/project"

	// bootPatience is the time limit for the boot of the parent.
	bootPatience = time.Minute

	// prepareTimeLimit is the time limit for the script that prepares the parent.
	prepareTimeLimit = 30 * time.Minute

	// removalPatience is the time limit for the removal of a VM.
	removalPatience = 30 * time.Second
)

// machine describes the VMs.
type machine struct {
	// Kiln is the program kiln.
	Kiln string

	// Kernel and Image are the guest kernel and its root file system, which contains
	// kiln-agent. No VM writes to the image.
	Kernel, Image string

	// KernelArguments contains arguments in addition to those of Kiln.
	KernelArguments string

	// CPUs and Memory are the size of each VM.
	CPUs   int
	Memory kiln.ByteSize

	// Reach contains the destinations that the guests may reach, as in
	// [kiln.Network]. If it is empty, the VMs have no network.
	Reach []string
}

// command returns the command for the program kiln. In a process group of its
// own, it does not receive the SIGINT of a terminal. The runner ends its VMs
// itself.
func (m machine) command() *exec.Cmd {
	command := exec.Command(m.Kiln)
	command.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
	return command
}

// spec describes the parent VM. Its files are in a directory of the host.
func (m machine) spec(directory string) kiln.Spec {
	spec := kiln.Spec{
		Name:   parentName,
		Boot:   kiln.Boot{Kernel: m.Kernel, ExtraArguments: m.KernelArguments},
		CPU:    kiln.CPU{Count: m.CPUs},
		Memory: kiln.Memory{Size: m.Memory},
		// The writes of each VM go to an unnamed file that is deleted with the VM. A
		// fork gives the clone such an overlay of its own.
		Disks:     []kiln.Disk{{Path: m.Image, TemporaryOverlay: directory}},
		Vsock:     &kiln.Vsock{Socket: filepath.Join(directory, parentName+".vsock")},
		Serial:    kiln.Serial{Output: kiln.SerialNone},
		Lifecycle: kiln.Lifecycle{Forkable: true},
	}
	if len(m.Reach) > 0 {
		spec.Networks = []kiln.Network{m.network()}
	}
	return spec
}

// network describes the network card of each VM.
func (m machine) network() kiln.Network {
	return kiln.Network{ID: networkCard, Backend: kiln.NetworkUser, Reach: m.Reach}
}

// parent is a paused VM that contains the project and the result of its
// preparation. Each job runs in a clone.
type parent struct {
	machine   machine
	process   *kiln.Process
	directory string
}

// startParent boots a VM, copies the project into it, and runs the script that
// prepares it. log receives the output of the script.
func startParent(
	ctx context.Context, machine machine, project, script string, log io.Writer,
) (*parent, error) {
	directory, err := os.MkdirTemp("", "ci-runner-")
	if err != nil {
		return nil, err
	}
	process, err := kiln.Launch(ctx, machine.command(), filepath.Join(directory, "parent.sock"))
	if err != nil {
		return nil, errors.Join(err, os.RemoveAll(directory))
	}
	started := &parent{machine: machine, process: process, directory: directory}
	if err := started.prepare(ctx, project, script, log); err != nil {
		return nil, errors.Join(fmt.Errorf("cannot prepare the parent VM: %w", err), started.close())
	}
	return started, nil
}

// prepare boots the VM, does the work that all jobs share, and pauses the VM.
func (p *parent) prepare(ctx context.Context, project, script string, log io.Writer) error {
	ctx, cancel := context.WithTimeout(ctx, prepareTimeLimit)
	defer cancel()
	if _, err := p.process.Run(ctx, p.machine.spec(p.directory)); err != nil {
		return err
	}
	agent := p.process.Agent(parentName, kiln.WithPatience(bootPatience))
	if err := agent.Command("mkdir", "-p", filepath.Dir(projectDirectory)).Run(ctx); err != nil {
		return err
	}
	if err := agent.CopyIn(ctx, project, projectDirectory); err != nil {
		return err
	}
	// Without sync, each clone would write the same data to its own disk later.
	command := agent.Command("sh", "-ec", script+"\nsync")
	command.Dir, command.MaxOutput = projectDirectory, maxLogSize
	command.Stdout, command.Stderr = log, log
	if err := command.Run(ctx); err != nil {
		return err
	}
	// A paused guest writes nothing to its disk, so a fork adds no layer to the
	// disk, which can have at most 16.
	_, err := p.process.Pause(ctx, parentName)
	return err
}

// close ends the VM, and removes its files.
func (p *parent) close() error {
	// An error means that the process has already ended.
	_ = p.process.Kill()
	ctx, cancel := context.WithTimeout(context.Background(), removalPatience)
	defer cancel()
	// The result of a killed process is always an error.
	_ = p.process.Exited(ctx)
	return os.RemoveAll(p.directory)
}

// clone is a VM for one job.
type clone struct {
	vm    kiln.ForkedChild
	agent *kiln.Agent
	files []string
}

// fork creates a clone, which continues from the state of the parent.
func (p *parent) fork(ctx context.Context, name string) (*clone, error) {
	child := kiln.Child{
		Name:        name,
		Socket:      filepath.Join(p.directory, name+".sock"),
		VsockSocket: filepath.Join(p.directory, name+".vsock"),
	}
	if len(p.machine.Reach) > 0 {
		networks, err := kiln.CreateNetworks(ctx, p.machine.command(), p.machine.network(), 1)
		if err != nil {
			return nil, err
		}
		// The clone has its own copies of the open files.
		defer networks[0].Close()
		child.Networks = map[string]kiln.ChildNetwork{networkCard: networks[0]}
	}
	forks, err := p.process.Fork(ctx, parentName, []kiln.Child{child})
	if err != nil {
		return nil, err
	}
	forked := forks.Children[0]
	if forked.Err != nil {
		return nil, forked.Err
	}
	return &clone{
		vm: forked, agent: kiln.NewAgent(child.VsockSocket),
		files: []string{child.Socket, child.VsockSocket},
	}, nil
}

// remove kills the VM with all of its processes, and removes its files. It also
// works after the end of the context of the job.
func (c *clone) remove() error {
	ctx, cancel := context.WithTimeout(context.Background(), removalPatience)
	defer cancel()
	err := c.vm.Delete(ctx, c.vm.Name)
	for _, file := range c.files {
		err = errors.Join(err, os.Remove(file))
	}
	return err
}
