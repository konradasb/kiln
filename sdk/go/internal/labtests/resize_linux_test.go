package labtests

import (
	"errors"
	"os"
	"strings"
	"testing"

	"github.com/konradasb/kiln/sdk/go"
)

// TestAResizedVMIsRestoredOnAnotherTap covers limits, memory hotplug, a
// snapshot, and a restore with another tap device.
func TestAResizedVMIsRestoredOnAnotherTap(t *testing.T) {
	h := newHost(t)
	h.enterNetwork(map[string]string{"tap0": "10.9.0.1/24", "tap1": "10.9.0.1/24"})
	// Both taps have the same hardware address, as behind a bridge: a
	// restored guest still has the address of the first tap in its ARP cache.
	for _, tap := range []string{"tap0", "tap1"} {
		h.command("ip", "link", "set", tap, "address", "02:00:00:00:00:01")
	}
	h.command("ip", "link", "set", "tap1", "down")

	vmm := h.launch("web")
	version, err := vmm.Version(h.ctx)
	h.check(err)
	for _, feature := range []kiln.Feature{
		kiln.FeatureMemoryGrowth, kiln.FeatureBalloon, kiln.FeatureRateLimits, kiln.FeatureSnapshot,
	} {
		if !version.Has(feature) {
			t.Fatalf("the feature %s is missing", feature)
		}
	}
	const oldSize, newSize = 256 * kiln.MiB, 768 * kiln.MiB
	spec := h.spec("web", startAgent)
	spec.CPU.Count = 2
	spec.Memory = kiln.Memory{Size: oldSize, Max: kiln.GiB}
	spec.Balloon = &kiln.Balloon{}
	limited := h.newDisk("data")
	limited.Overlay = ""
	limited.RateLimit = &kiln.RateLimit{Bandwidth: 64 * kiln.MiB, Operations: 5000}
	spec.Disks = append(spec.Disks, limited)
	spec.Networks = []kiln.Network{{Tap: "tap0"}}
	spec.Serial = kiln.Serial{Output: kiln.SerialFile, Path: h.path("web.console")}
	spec.Lifecycle.OnStop = kiln.OnStopExit
	_, err = vmm.Run(h.ctx, spec)
	h.check(err)

	// The daemon restarts, and finds the VM by its socket.
	client := kiln.NewClient(h.path("web.sock"))
	const ping = "busybox ping -c 1 -W 5 10.9.0.1 > /dev/null && cat /sys/class/net/eth0/mtu"
	h.shell("web", "busybox mkdir -p /sys; busybox mount -t sysfs none /sys; "+
		"ip address add 10.9.0.2/24 dev eth0; ip link set eth0 up")
	h.expect("web", ping, "1400\n")

	// The guest gets more memory. The client waits for an event instead of
	// polling.
	h.check(client.ResizeMemory(h.ctx, "web", newSize))
	sum := h.shell("web", "busybox mount -o remount,size=1G /tmp; "+
		"busybox dd if=/dev/urandom of=/tmp/file bs=1M count=300 2>/dev/null; busybox md5sum /tmp/file")
	err = client.ResizeMemory(h.ctx, "web", oldSize-kiln.MiB)
	if !errors.Is(err, kiln.ErrInvalidValue) {
		t.Errorf("got %v", err)
	}
	balloon, err := client.Balloon(h.ctx, "web")
	h.check(err)
	if balloon.Guest == nil || *balloon.Guest.Total < 600*kiln.MiB {
		t.Errorf("got the statistics %+v", balloon.Guest)
	}

	_, err = client.Pause(h.ctx, "web")
	h.check(err)
	_, err = client.Snapshot(h.ctx, "web", h.path("saved"))
	h.check(err)
	h.check(vmm.Kill())
	if err := vmm.Exited(h.ctx); err == nil || h.ctx.Err() != nil {
		t.Errorf("the killed process exited with %v", err)
	}

	// The VM is restored on another host, which requires no other files.
	h.command("ip", "link", "set", "tap0", "down")
	h.command("ip", "link", "set", "tap1", "up")
	again := h.launch("again")
	vm, err := again.Restore(h.ctx, h.path("saved"), kiln.Paused(), kiln.WithOverrides(kiln.Overrides{
		Name:     "again",
		Networks: map[string]kiln.NetworkOverrides{"net0": {Tap: "tap1"}},
		Vsock:    &kiln.VsockOverrides{Socket: h.path("again.vsock")},
		Serial:   kiln.Serial{Output: kiln.SerialFile, Path: h.path("again.console")},
		// The behaviour after a stop is not part of the snapshot.
		Lifecycle: kiln.LifecycleOverrides{OnStop: kiln.OnStopExit},
	}))
	h.check(err)
	if vm.State != kiln.StatePaused || vm.Memory.Size != newSize || vm.Spec.Networks[0].Tap != "tap1" {
		t.Errorf("got %+v", vm)
	}
	_, err = again.Resume(h.ctx, "again")
	h.check(err)
	h.expect("again", ping, "1400\n")

	// A snapshot is possible immediately, before all memory has been read. The
	// files of the first snapshot can be removed, because the process keeps them
	// open.
	_, err = again.Snapshot(h.ctx, "again", h.path("later"))
	h.check(err)
	h.check(os.RemoveAll(h.path("saved")))
	h.expect("again", "busybox md5sum /tmp/file", sum)
	h.shell("again", "rm /tmp/file")
	h.check(again.ResizeMemory(h.ctx, "again", oldSize))

	// The process exits after the guest.
	_, err = h.agent("again").Command("sh", "-c", "echo BYE > /dev/console; busybox poweroff -f").Output(h.ctx)
	if err == nil {
		t.Error("the guest is still running")
	}
	stop, err := again.Wait(h.ctx, "again")
	if err == nil && stop.Reason != kiln.StopPoweredOff {
		t.Errorf("got %+v", stop)
	}
	h.check(again.Exited(h.ctx))
	console, err := os.ReadFile(h.path("again.console"))
	h.check(err)
	if !strings.Contains(string(console), "BYE") {
		t.Errorf("got the console output %q", console)
	}
}
