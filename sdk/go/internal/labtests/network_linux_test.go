package labtests

import (
	"errors"
	"io"
	"net"
	"net/netip"
	"os/exec"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/konradasb/kiln/sdk/go"
)

// enterNetwork moves this test to a private network namespace with tap devices
// that have these addresses.
func (h host) enterNetwork(taps map[string]string) {
	h.Helper()
	// Only this thread and its child processes use the namespace. The thread stays
	// locked until the goroutine exits, so it is never reused.
	runtime.LockOSThread()
	h.check(syscall.Unshare(syscall.CLONE_NEWNET))
	for tap, address := range taps {
		for _, arguments := range []string{
			"tuntap add " + tap + " mode tap vnet_hdr multi_queue",
			"address add " + address + " dev " + tap,
			"link set " + tap + " up mtu 1400",
		} {
			h.command("ip", strings.Fields(arguments)...)
		}
	}
}

func TestAForkGetsATapDevice(t *testing.T) {
	h := newHost(t)
	h.enterNetwork(map[string]string{"tap0": "10.9.0.1/24", "tap1": "10.9.1.1/24"})

	vmm := h.launch("web")
	spec := h.spec("web", startAgent)
	spec.Lifecycle.Forkable = true
	spec.Networks = []kiln.Network{{Tap: "tap0", Queues: 2}}
	_, err := vmm.Run(h.ctx, spec)
	h.check(err)
	const ping = "busybox ping -c 1 -W 5 10.9.N.1 > /dev/null && echo there"
	h.shell("web", "ip address add 10.9.0.2/24 dev eth0; ip link set eth0 up")
	h.expect("web", strings.ReplaceAll(ping, "N", "0"), "there\n")

	child := kiln.Child{
		Name: "a", Socket: h.path("a.sock"), VsockSocket: h.path("a.vsock"),
		Networks: map[string]kiln.ChildNetwork{"net0": {Tap: "nothing"}},
	}
	_, err = vmm.Fork(h.ctx, "web", []kiln.Child{child})
	if err == nil || !strings.Contains(err.Error(), `tap device "nothing"`) {
		t.Error(err)
	}
	child.Networks["net0"] = kiln.ChildNetwork{Tap: "tap0"}
	if _, err = vmm.Fork(h.ctx, "web", []kiln.Child{child}); !errors.Is(err, syscall.EBUSY) {
		t.Error(err)
	}
	child.Networks["net0"] = kiln.ChildNetwork{Tap: "tap1"}
	forks, err := vmm.Fork(h.ctx, "web", []kiln.Child{child})
	h.check(err)
	h.killLater(forks.Children[0])
	h.shell("a", "ip address add 10.9.1.2/24 dev eth0")
	h.expect("a", strings.ReplaceAll(ping, "N", "1"), "there\n")
	vm, err := forks.Children[0].VM(h.ctx, "a")
	h.check(err)
	if tap := vm.Spec.Networks[0].Tap; tap != "tap1" {
		t.Error(tap)
	}
}

func TestAForkGetsANewNetwork(t *testing.T) {
	h := newHost(t)
	h.enterNetwork(nil)

	vmm := h.launch("web")
	spec := h.spec("web", "busybox nc -lk -p 7000 -e busybox echo HELLO & "+startAgent)
	spec.Lifecycle.Forkable = true
	spec.Networks = []kiln.Network{{Backend: kiln.NetworkAutomatic, Queues: 2}}
	vm, err := vmm.Run(h.ctx, spec)
	h.check(err)
	h.shell("web", "true")

	card := vm.Spec.Networks[0]
	program := exec.Command(filepath.Join(h.lab, "programs/kiln"))
	networks, err := kiln.CreateNetworks(h.ctx, program, card, 2)
	h.check(err)
	children := make([]kiln.Child, len(networks))
	for index, network := range networks {
		name := string(rune('a' + index))
		children[index] = kiln.Child{
			Name: name, Socket: h.path(name + ".sock"), VsockSocket: h.path(name + ".vsock"),
			Networks: map[string]kiln.ChildNetwork{card.ID: network},
		}
	}
	forks, err := vmm.Fork(h.ctx, "web", children)
	for _, network := range networks {
		h.check(network.Close())
	}
	h.check(err)
	addresses := []netip.Addr{vm.Addresses[card.ID]}
	for _, child := range forks.Children {
		h.killLater(child)
		vm, err := child.VM(h.ctx, child.Name)
		h.check(err)
		addresses = append(addresses, vm.Addresses[card.ID])
	}
	for index, address := range addresses {
		if slices.Contains(addresses[:index], address) {
			t.Errorf("two VMs have the address %v", address)
		}
		h.expectGreeting(netip.AddrPortFrom(address, 7000))
	}
}

// expectGreeting waits until the server in a guest greets a client on the host.
func (h host) expectGreeting(address netip.AddrPort) {
	h.Helper()
	for {
		conn, err := net.DialTimeout("tcp", address.String(), time.Second)
		if err == nil {
			greeting, err := io.ReadAll(conn)
			conn.Close()
			if err == nil && string(greeting) == "HELLO\n" {
				return
			}
		}
		if h.ctx.Err() != nil {
			h.Fatalf("no greeting from %v: %v", address, err)
		}
		time.Sleep(10 * time.Millisecond)
	}
}
