package kiln_test

import (
	"context"
	"errors"
	"fmt"
	"log"
	"os"
	"os/exec"
	"time"

	"github.com/konradasb/kiln/sdk/go"
)

func Example() {
	ctx := context.Background()
	vmm, err := kiln.Launch(ctx, exec.Command("kiln"), "/run/web.sock")
	if err != nil {
		log.Fatal(err)
	}
	vm, err := vmm.Run(ctx, kiln.Spec{
		Name:   "web",
		Boot:   kiln.Boot{Kernel: "/images/vmlinux"},
		Memory: kiln.Memory{Size: 512 * kiln.MiB},
		Disks:  []kiln.Disk{{Path: "/images/web.ext4", Overlay: "/images/web.overlay"}},
		Vsock:  &kiln.Vsock{Socket: "/run/web.vsock"},
	})
	if err != nil {
		log.Fatal(err)
	}
	output, err := kiln.NewAgent("/run/web.vsock").Command("uname", "-r").Output(ctx)
	if err != nil {
		log.Fatal(err)
	}
	fmt.Printf("%s runs Linux %s", vm.Name, output)
	if err := vmm.Delete(ctx, vm.Name); err != nil {
		log.Fatal(err)
	}
}

func ExampleAgent_Command() {
	agent := kiln.NewAgent("/run/web.vsock", kiln.WithPatience(time.Minute))
	command := agent.Command("sh", "-c", "make test")
	command.Dir = "/srv/project"
	command.Env = map[string]string{"CI": "true"}
	command.Stdout, command.Stderr = os.Stdout, os.Stderr

	err := command.Run(context.Background())
	var exit *kiln.ExitError
	switch {
	case errors.As(err, &exit):
		fmt.Println("the tests failed with code", exit.ExitCode())
	case err != nil:
		log.Fatal(err)
	}
}

func ExampleClient_Snapshot() {
	ctx := context.Background()
	client := kiln.NewClient("/run/web.sock")
	if _, err := client.Snapshot(ctx, "web", "/snapshots/web"); err != nil {
		log.Fatal(err)
	}

	// Another process restores the VM, with its own sockets.
	vmm, err := kiln.Launch(ctx, exec.Command("kiln"), "/run/web-2.sock")
	if err != nil {
		log.Fatal(err)
	}
	vm, err := vmm.Restore(ctx, "/snapshots/web", kiln.WithOverrides(kiln.Overrides{
		Name:  "web-2",
		Vsock: &kiln.VsockOverrides{Socket: "/run/web-2.vsock"},
	}))
	if err != nil {
		log.Fatal(err)
	}
	fmt.Println(vm.Name, "is", vm.State)
}

func ExampleClient_Fork() {
	ctx := context.Background()
	var children []kiln.Child
	for number := range 10 {
		name := fmt.Sprintf("web-%d", number)
		children = append(children, kiln.Child{
			Name:        name,
			Socket:      "/run/" + name + ".sock",
			VsockSocket: "/run/" + name + ".vsock",
		})
	}
	forks, err := kiln.NewClient("/run/web.sock").Fork(ctx, "web", children)
	if err != nil {
		log.Fatal(err)
	}
	for _, child := range forks.Children {
		if child.Err != nil {
			log.Printf("%s: %v", child.Name, child.Err)
		}
	}
}

func ExampleClient_Events() {
	client := kiln.NewClient("/run/web.sock")
	for event, err := range client.Events(context.Background(), "web", 0) {
		if err != nil {
			log.Fatal(err)
		}
		fmt.Println(event.Time.Format(time.TimeOnly), event.Type)
	}
}

func ExampleErrorCode() {
	err := kiln.NewClient("/run/web.sock").Delete(context.Background(), "web")
	var problem *kiln.Error
	switch {
	case errors.Is(err, kiln.ErrNotConnected), errors.Is(err, kiln.ErrVMNotFound):
		fmt.Println("it is gone already")
	case errors.As(err, &problem):
		fmt.Println(problem.Detail, problem.Fix)
	}
}
