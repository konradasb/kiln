// Package kiln runs virtual machines with Kiln.
//
// Each VM has its own kiln process, which serves an API on a Unix socket.
// [Launch] starts such a process, and [NewClient] connects to an existing one:
//
//	vmm, err := kiln.Launch(ctx, exec.Command("kiln"), "/run/web.sock")
//	if err != nil {
//		return err
//	}
//	vm, err := vmm.Run(ctx, kiln.Spec{
//		Name:   "web",
//		Boot:   kiln.Boot{Kernel: "/images/vmlinux"},
//		Memory: kiln.Memory{Size: 512 * kiln.MiB},
//		Disks:  []kiln.Disk{{Path: "/images/web.ext4"}},
//		Vsock:  &kiln.Vsock{Socket: "/run/web.vsock"},
//	})
//
// If the guest runs kiln-agent, this program can run commands in it, similar to
// [os/exec.Cmd]:
//
//	agent := kiln.NewAgent("/run/web.vsock")
//	output, err := agent.Command("uname", "-r").Output(ctx)
//
// [Agent.CopyIn] and [Agent.CopyOut] copy files, and [Agent.Dial] connects to a
// TCP server in the guest, which needs no network card.
//
// [Client.Snapshot] saves a VM, and [Client.Restore] restores it in another
// process. [Client.Fork] creates clones of a running VM, and [Client.Migrate]
// moves it to another host.
//
// [NewRemoteClient] connects to a VM on another host, which "kiln expose"
// serves over TLS:
//
//	client, err := kiln.NewRemoteClient("10.0.0.2:7443", kiln.Credentials{
//		Certificate:   "client.pem",
//		Key:           "client.key",
//		HostAuthority: "clients.pem",
//	})
//
// [NewRemoteClientWithToken] connects to VMs behind a gateway that identifies
// its clients by access tokens.
//
// # Errors
//
// Each error of Kiln has a stable code, with a constant in this package:
//
//	if errors.Is(err, kiln.ErrVMNotFound) {
//		...
//	}
//
// [errors.As] with an [*Error] returns the details: the failed operation, the
// cause and the fix.
//
// # Contexts
//
// A request ends with its context, and then returns the cause. A cancelled
// snapshot is discarded, and a cancelled [Client.Fork] kills existing children.
// Any other operation may have taken effect or not, as after [ErrInterrupted].
// [Client.VM] returns the actual state.
package kiln
