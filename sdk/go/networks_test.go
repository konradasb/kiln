package kiln

import (
	"context"
	"errors"
	"io/fs"
	"net/netip"
	"os"
	"os/exec"
	"slices"
	"strings"
	"syscall"
	"testing"
	"time"
)

// sendNetworks plays the role of "kiln network create". It sends two networks,
// whose files contain their position.
func sendNetworks() {
	expected := []string{"network", "create", "--count", "2"}
	if !slices.Equal(os.Args[1:5], expected) || !strings.Contains(os.Args[5], "automatic") {
		panic(os.Args)
	}
	var files []int
	for _, content := range []string{"0", "1", "2", "3"} {
		file, err := os.CreateTemp("", "kiln")
		if err != nil {
			panic(err)
		}
		os.Remove(file.Name())
		file.WriteString(content)
		files = append(files, int(file.Fd()))
	}
	line := `[{"device":{"fd":0},"other_queues":[{"fd":1}],"mtu":1500,"rules":{"fd":2},"address":"10.1.2.3"},` +
		`{"device":{"fd":3},"mtu":65520,"ports":["8080:80"]}]` + "\n"
	if err := syscall.Sendmsg(1, []byte(line[:9]), syscall.UnixRights(files...), nil, 0); err != nil {
		panic(err)
	}
	os.Stdout.WriteString(line[9:])
	os.Exit(0)
}

func TestNetworksComeWithTheirFiles(t *testing.T) {
	card := Network{ID: "net0", Backend: NetworkAutomatic}
	networks, err := CreateNetworks(t.Context(), fakeCommand("networks"), card, 2)
	if err != nil {
		t.Fatal(err)
	}
	if len(networks) != 2 || networks[0].Address != netip.MustParseAddr("10.1.2.3") ||
		networks[0].MTU != 1500 || !slices.Equal(networks[1].Ports, []string{"8080:80"}) {
		t.Errorf("got %+v", networks)
	}
	first := networks[0]
	files := []*os.File{first.Device, first.OtherQueues[0], first.Rules, networks[1].Device}
	for position, file := range files {
		content := make([]byte, 1)
		if _, err := file.ReadAt(content, 0); err != nil || content[0] != byte('0'+position) {
			t.Errorf("file %d: got %q, %v", position, content, err)
		}
	}
	for _, network := range networks {
		if err := network.Close(); err != nil {
			t.Error(err)
		}
	}
	if _, err := first.Rules.Stat(); !errors.Is(err, fs.ErrClosed) {
		t.Error(err)
	}
}

func TestAFailureToCreateNetworksIsReported(t *testing.T) {
	card := Network{Backend: NetworkAutomatic}
	_, err := CreateNetworks(t.Context(), fakeCommand("fail"), card, 1)
	if err == nil || !strings.HasSuffix(err.Error(), "exit status 1: error: no KVM") {
		t.Error(err)
	}
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	if _, err := CreateNetworks(ctx, fakeCommand("networks"), card, 1); !errors.Is(err, context.Canceled) {
		t.Error(err)
	}
}

func TestAProcessThatSurvivesDoesNotExceedTheContext(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 200*time.Millisecond)
	defer cancel()
	// The second process has the socket and the standard error too, and is not killed.
	command := exec.Command("/bin/sh", "-c", "sleep 8 & wait")
	started := time.Now()
	_, err := CreateNetworks(ctx, command, Network{Backend: NetworkAutomatic}, 1)
	if !errors.Is(err, context.DeadlineExceeded) {
		t.Error(err)
	}
	if elapsed := time.Since(started); elapsed > 4*time.Second {
		t.Errorf("the call took %s", elapsed)
	}
}
