package kiln

import (
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

func TestAJailIsArguments(t *testing.T) {
	jail := Jail{
		Root: "/srv/web", User: 1000, Group: 36, Socket: "/api.sock",
		NetworkNamespace: "/run/netns/web", ControlGroup: "kiln/web",
		ControlGroupLimits: map[string]string{"pids.max": "64", "memory.max": "1G"},
		OpenFiles:          512, FileSize: 10 * GiB,
	}
	want := []string{
		"jail", "--root=/srv/web", "--user", "1000:36", "--socket=/api.sock",
		"--network-namespace=/run/netns/web", "--cgroup=kiln/web",
		"--cgroup-limit", "memory.max=1G", "--cgroup-limit", "pids.max=64",
		"--open-files", "512", "--file-size", "10GiB",
	}
	if got := jail.arguments(); !slices.Equal(got, want) {
		t.Errorf("got %q", got)
	}
	want = []string{"jail", "--root=/srv/web", "--user", "1000", "--socket=/run/api.sock"}
	if got := (Jail{Root: "/srv/web", User: 1000}).arguments(); !slices.Equal(got, want) {
		t.Errorf("got %q", got)
	}
}

func TestAPathInAJailIsBelowItsRoot(t *testing.T) {
	jail := Jail{Root: "/srv/web"}
	for path, want := range map[string]string{
		"/run/api.sock":     "/srv/web/run/api.sock",
		"disk":              "/srv/web/disk",
		"/":                 "/srv/web",
		"/../../etc/shadow": "/srv/web/etc/shadow",
	} {
		if got := jail.Path(path); got != want {
			t.Errorf("%s is %s", path, got)
		}
	}
}

func TestAJailNeedsASocketThatClientsCanReach(t *testing.T) {
	// In the jail, the path is short enough for Kiln.
	jail := Jail{Root: filepath.Join(t.TempDir(), strings.Repeat("x", 110)), User: 1000}
	_, err := LaunchInJail(t.Context(), exec.Command("/nothing"), jail)
	if err == nil || !strings.Contains(err.Error(), "bytes exceeds the limit") {
		t.Errorf("unexpected error %v", err)
	}
}
