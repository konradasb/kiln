package labtests

import (
	"bytes"
	"fmt"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/konradasb/kiln/sdk/go"
)

// ping sends a packet to the host's end of a network.
const ping = "busybox ping -c 1 -W 5 10.9.0.1 > /dev/null && echo there"

// writeName makes a guest write a name to its memory and to a block of its
// disk. The write bypasses the page cache of the guest and is not followed by a
// flush, so Kiln alone must include it in a checkpoint.
func (r *jailedRun) writeName(name string, block int) {
	r.Helper()
	r.shell(fmt.Sprintf(`echo %[1]s > /tmp/name; busybox yes %[1]s | busybox head -c 4096 > /tmp/block
		busybox dd if=/tmp/block of=/dev/vda bs=4096 seek=%[2]d oflag=direct conv=notrunc 2> /dev/null`,
		name, block))
}

// expectName fails the test if the memory or the disk contains another name.
func (r *jailedRun) expectName(name string, block int) {
	r.Helper()
	r.expect(fmt.Sprintf(`cat /tmp/name; busybox dd if=/dev/vda bs=4096 skip=%d count=1 iflag=direct \
		2> /dev/null | busybox head -n 1`, block), name+"\n"+name+"\n")
}

// TestAPlatformMovesAndForksCheckpoints saves jailed VMs as checkpoints in a
// chunk store, and restores them in other jails.
func TestAPlatformMovesAndForksCheckpoints(t *testing.T) {
	h := newHost(t)
	image, err := os.ReadFile(filepath.Join(h.lab, rootDiskFile))
	h.check(err)
	// The block follows the file system.
	block := len(image) / diskBlockSize
	p := newPlatform(h, 4)
	web := p.boot("web", append(image, make([]byte, diskBlockSize)...))
	web.shell("ip address add 10.9.0.2/24 dev eth0; ip link set eth0 up; busybox seq 100000 > /tmp/numbers")
	web.expect(ping, "there\n")
	if !web.console.has("READY") {
		t.Error("the console has no output of the guest")
	}
	sum := web.shell("busybox md5sum /tmp/numbers")
	web.writeName("one", block)

	// Standby: no resources of the VM remain on the host.
	standby := web.save(nil)
	web.end()
	if !bytes.HasPrefix(standby.disk[len(image):], []byte("one\n")) {
		t.Error("the disk is older than the memory")
	}

	// The VM is restored in another jail, and saved again before all memory has
	// arrived.
	again := p.resume("again", standby)
	again.expectName("one", block)
	again.writeName("two", block)
	next := again.save(standby)
	_, err = again.Resume(h.ctx, "again")
	h.check(err)
	again.expect("busybox md5sum /tmp/numbers", sum)
	again.expect(ping, "there\n")
	again.shell("echo READY-AGAIN > /dev/ttyS0")
	for !again.console.has("READY-AGAIN") {
		h.check(h.ctx.Err())
		time.Sleep(time.Millisecond)
	}
	again.writeName("three", block)

	// A fork consists of two VMs that are restored from one checkpoint.
	a, b := p.resume("a", next), p.resume("b", next)
	for _, fork := range []*jailedRun{a, b} {
		fork.expectName("two", block)
		fork.expect("busybox md5sum /tmp/numbers", sum)
		fork.expect(ping, "there\n")
	}
	a.writeName("a", block)
	a.expectName("a", block)
	b.expectName("two", block)
	again.expectName("three", block)

	// The stop reason of the guest is reported, and the disk contains its writes.
	_ = a.agent().Command("busybox", "poweroff", "-f").Run(h.ctx)
	stop, err := a.Wait(h.ctx, "a")
	h.check(err)
	if stop.Reason != kiln.StopPoweredOff {
		t.Errorf("got the stop reason %+v", stop)
	}
	if !bytes.HasPrefix(a.disk.frozen()[len(image):], []byte("a\n")) {
		t.Error("the disk lacks what the guest wrote")
	}
}
