package labtests

import (
	"bufio"
	"io"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/konradasb/kiln/sdk/go"
)

// createCertificates creates an authority and the certificates of a host and a
// client, with the extensions of those in the guide to remote access.
const createCertificates = `set -e
create_key() {
    openssl req -new -newkey ec -pkeyopt ec_paramgen_curve:P-256 \
        -pkeyopt ec_param_enc:named_curve -nodes -subj "/CN=$1" -keyout $1.key -out $1.csr
}
authority() {
    create_key $1
    printf '%s\n' basicConstraints=critical,CA:TRUE keyUsage=critical,keyCertSign \
        subjectKeyIdentifier=hash >$1.ext
    openssl x509 -req -sha256 -in $1.csr -signkey $1.key -days 2 -extfile $1.ext -out $1.pem
}
sign() {
    name=$1 authority=$2 serial=$3
    shift 3
    create_key $name
    printf '%s\n' basicConstraints=critical,CA:FALSE keyUsage=critical,digitalSignature \
        authorityKeyIdentifier=keyid "$@" >$name.ext
    openssl x509 -req -sha256 -in $name.csr -CA $authority.pem -CAkey $authority.key \
        -set_serial $serial -days 2 -extfile $name.ext -out $name.pem
    openssl verify -x509_strict -CAfile $authority.pem $name.pem
}
authority authority
sign host authority 1 extendedKeyUsage=serverAuth subjectAltName=IP:127.0.0.1
sign client authority 2 extendedKeyUsage=clientAuth`

// expose serves a VM over TCP with "kiln expose". It returns a client, and a
// function that waits until the command exits.
func (h host) expose(name string) (*kiln.Client, func() error) {
	h.Helper()
	client, _, wait := h.exposeAt(name)
	return client, wait
}

// exposeAt is like expose, and also returns the address.
func (h host) exposeAt(name string) (*kiln.Client, string, func() error) {
	h.Helper()
	script := exec.Command("sh", "-c", createCertificates)
	script.Dir = h.directory
	if output, err := script.CombinedOutput(); err != nil {
		h.Fatalf("%v: %s", err, output)
	}
	command := exec.Command(filepath.Join(h.lab, "programs/kiln"), "expose",
		"--socket", h.path(name+".sock"), "--listen", "127.0.0.1:0",
		"--certificate", h.path("host.pem"), "--key", h.path("host.key"),
		"--client-authority", h.path("authority.pem"))
	output, err := command.StdoutPipe()
	h.check(err)
	h.check(command.Start())
	h.Cleanup(func() { _ = command.Process.Kill() })
	address, err := bufio.NewReader(output).ReadString('\n')
	h.check(err)
	address = strings.TrimSpace(address)
	client, err := kiln.NewRemoteClient(address, kiln.Credentials{
		Certificate: h.path("client.pem"), Key: h.path("client.key"),
		HostAuthority: h.path("authority.pem"),
	})
	h.check(err)
	return client, address, command.Wait
}

// expectEcho fails the test unless the guest echoes console input.
func (h host) expectEcho(client *kiln.Client, name string) {
	h.Helper()
	console, err := client.Console(h.ctx, name)
	h.check(err)
	defer console.Close()
	// Input is lost until the guest has loaded the serial driver.
	ticker := time.NewTicker(100 * time.Millisecond)
	defer ticker.Stop()
	go func() {
		for range ticker.C {
			if _, err := io.WriteString(console, "hello\n"); err != nil {
				return
			}
		}
	}()
	lines := bufio.NewScanner(console)
	for lines.Scan() {
		if strings.Contains(lines.Text(), "got hello") {
			return
		}
	}
	h.Fatalf("the console of %s ended: %v", name, lines.Err())
}

func TestTheAgentOfAVMOnAnotherHostIsReachable(t *testing.T) {
	h := newHost(t)
	h.launch("web")
	remote, _ := h.expose("web")
	_, err := remote.Run(h.ctx, h.spec("web", startAgent))
	h.check(err)
	agent := remote.Agent("web", kiln.WithPatience(patience/2))
	if output := h.shellOf(agent, "web", "echo hello"); output != "hello\n" {
		t.Errorf("got %q", output)
	}
	h.check(remote.Delete(h.ctx, "web"))
}

func TestAVMOnAnotherHostIsSavedHere(t *testing.T) {
	h := newHost(t)
	h.launch("web")
	remote, exposed := h.expose("web")
	spec := h.spec("web", "while read line; do echo got $line; done")
	spec.Memory.TrackChanges = true
	_, err := remote.Run(h.ctx, spec)
	h.check(err)
	h.expectEcho(remote, "web")

	full, err := remote.Snapshot(h.ctx, "web", h.path("full"))
	h.check(err)
	later, err := remote.Snapshot(h.ctx, "web", h.path("later"), kiln.ChangesSince(full.ID))
	h.check(err)
	if later.Parent != full.ID {
		t.Errorf("got %+v", later)
	}
	restored := h.launch("restored")
	_, err = restored.Restore(h.ctx, h.path("later"), kiln.WithParents(h.path("full")),
		kiln.WithOverrides(kiln.Overrides{
			Name: "restored", Vsock: &kiln.VsockOverrides{Socket: h.path("restored.vsock")},
		}))
	h.check(err)
	h.expectEcho(restored.Client, "restored")

	h.check(remote.Delete(h.ctx, "web"))
	h.check(exposed())
}

func TestAVMMovesToAnotherHost(t *testing.T) {
	h := newHost(t)
	source := h.launch("web")
	_, err := source.Run(h.ctx, h.spec("web", startAgent))
	h.check(err)
	h.shell("web", "echo web > /tmp/name")
	destination := h.launch("moved")
	remote, _ := h.expose("moved")
	overrides := func(name string) kiln.OverridesOption {
		return kiln.WithOverrides(kiln.Overrides{
			Vsock: &kiln.VsockOverrides{Socket: h.path(name + ".vsock")},
		})
	}
	stopped, err := source.Migrate(h.ctx, "web", remote, overrides("moved"))
	h.check(err)
	if stopped.Stop == nil || stopped.Stop.Reason != kiln.StopMigrated {
		t.Errorf("got %+v", stopped)
	}
	h.expect("moved", "cat /tmp/name", "web\n")
	h.check(source.Delete(h.ctx, "web"))
	// The other way, the destination is a process on this host.
	back := h.launch("back")
	_, err = destination.Migrate(h.ctx, "web", back.Client,
		overrides("back"), kiln.WithMaxPause(time.Second))
	h.check(err)
	h.expect("back", "cat /tmp/name", "web\n")
}
