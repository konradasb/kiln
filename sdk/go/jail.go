package kiln

import (
	"context"
	"maps"
	"os/exec"
	"path/filepath"
	"slices"
	"strconv"
)

// jailSocket is the default path of the API socket in a jail.
const jailSocket = "/run/api.sock"

// Jail isolates the process of a VM, so that a guest that escapes from its VM
// cannot access the host.
//
// The process sees only the files in the root directory, and runs as an
// unprivileged user. All paths in its requests, such as those in a [Spec], are
// relative to the jail. The caller must place the files of the VM there, before
// or after the start of the process, and make writable files belong to the
// user. The files are not removed with the VM.
type Jail struct {
	// Root is the directory that becomes the root of the file system.
	Root string

	// User is the user ID of the process. Group is its group ID, by default the
	// same number. Each VM should have its own user, because processes of the same
	// user can access each other.
	User, Group int

	// Socket is the path of the API socket in the jail. The default is
	// /run/api.sock.
	Socket string

	// NetworkNamespace is the network namespace to join, such as /run/netns/web.
	// The default is a new, empty one.
	NetworkNamespace string

	// ControlGroup is the control group (version 2) to join, such as kiln/web. It
	// is created if it does not exist.
	ControlGroup string

	// ControlGroupLimits contains the limits of the control group by file name,
	// such as "memory.max": "1G".
	ControlGroupLimits map[string]string

	// OpenFiles is the maximum number of open files of the process. Zero means the
	// default of Kiln.
	OpenFiles int

	// FileSize is the maximum size of files that the process writes. Zero means no
	// limit.
	FileSize ByteSize
}

// LaunchInJail starts a Kiln process in a jail, and waits until its API is
// available. It requires root privileges, which the process drops before it
// serves the API.
//
// Otherwise it behaves like [Launch]. The PID of the process stays the same.
func LaunchInJail(ctx context.Context, command *exec.Cmd, jail Jail) (*Process, error) {
	return launch(ctx, command, jail.arguments(), jail.Path(jail.socket()))
}

// Path converts a path in the jail to a path on the host.
//
// Do not follow links in the jail after the VM has run. A guest that escaped
// from its VM can have created links to locations outside the jail.
func (j Jail) Path(path string) string {
	// As in the jail, the result cannot be outside the root.
	return filepath.Join(j.Root, filepath.Join("/", path))
}

// socket returns the path of the API socket on the host.
func (j Jail) socket() string {
	if j.Socket == "" {
		return jailSocket
	}
	return j.Socket
}

// arguments returns the command-line arguments for the jail. A path that begins
// with a hyphen would be an option if it were an argument of its own.
func (j Jail) arguments() []string {
	user := strconv.Itoa(j.User)
	if j.Group != 0 {
		user += ":" + strconv.Itoa(j.Group)
	}
	arguments := []string{"jail", "--root=" + j.Root, "--user", user, "--socket=" + j.socket()}
	if j.NetworkNamespace != "" {
		arguments = append(arguments, "--network-namespace="+j.NetworkNamespace)
	}
	if j.ControlGroup != "" {
		arguments = append(arguments, "--cgroup="+j.ControlGroup)
	}
	for _, file := range slices.Sorted(maps.Keys(j.ControlGroupLimits)) {
		arguments = append(arguments, "--cgroup-limit", file+"="+j.ControlGroupLimits[file])
	}
	if j.OpenFiles != 0 {
		arguments = append(arguments, "--open-files", strconv.Itoa(j.OpenFiles))
	}
	if j.FileSize != 0 {
		arguments = append(arguments, "--file-size", j.FileSize.String())
	}
	return arguments
}
