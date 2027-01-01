package kiln

import (
	"fmt"
	"net"
	"os"
	"path/filepath"
	"strings"
	"syscall"
)

// maxLinks is the maximum number of symbolic links in a path, which is that of
// Linux.
const maxLinks = 40

// maxPathSize is the maximum size of the target of a symbolic link, which is that
// of Linux.
const maxPathSize = 4096

// currentUser returns the user of this process. Tests replace it.
var currentUser = os.Geteuid

// socketOwner is the user that the process at a socket must have.
//
// A client can have more rights than the process that it talks to. For example,
// root controls a VM whose process has a user of its own, and the socket is in a
// directory of this user. The path alone then does not determine the process.
type socketOwner struct {
	// isChecked is false for a socket of root or of the current user, because no
	// other user could have created it.
	isChecked bool
	user      uint32
}

// ownerOfSocket returns the owner of the socket at a path. It follows a symbolic
// link only if root or the current user controls it.
func ownerOfSocket(path string) (socketOwner, error) {
	current := uint32(currentUser())
	return ownerWithTrusted(path, func(user uint32) bool { return user == 0 || user == current })
}

// ownerWithTrusted does the same, but follows only the links of users that are
// trusted.
func ownerWithTrusted(path string, isTrusted func(uint32) bool) (socketOwner, error) {
	user, err := ownerOfFile(path, isTrusted)
	if err != nil {
		return socketOwner{}, err
	}
	return socketOwner{isChecked: !isTrusted(user), user: user}, nil
}

// check checks that the process at the other end of a new connection has this
// user.
func (o socketOwner) check(conn *net.UnixConn) error {
	if !o.isChecked {
		return nil
	}
	user, err := userOfPeer(conn)
	if err != nil {
		return fmt.Errorf("%w: the user of the process is unknown: %w", os.ErrPermission, err)
	}
	if user != o.user {
		return fmt.Errorf("%w: the socket belongs to the user %d, but the user of the process is %d",
			os.ErrPermission, o.user, user)
	}
	return nil
}

// ownerOfFile returns the owner of the file at a path. Each directory is opened
// relative to the previous one, so a concurrent replacement of a directory by a
// link has no effect.
func ownerOfFile(path string, isTrusted func(uint32) bool) (uint32, error) {
	start := "."
	if filepath.IsAbs(path) {
		start = "/"
	}
	directory, err := openDirectory(currentDirectory, start)
	if err != nil {
		return 0, err
	}
	// The variable changes to each further directory.
	defer func() { syscall.Close(directory) }()
	links := 0
	for rest := stepsOf(path); len(rest) > 0; {
		name := rest[0]
		rest = rest[1:]
		owner, isLink, err := statusAt(directory, name)
		if err != nil {
			return 0, err
		}
		if !isLink && len(rest) == 0 {
			return owner, nil
		}
		next := name
		if isLink {
			if err := checkLink(directory, name, owner, isTrusted); err != nil {
				return 0, err
			}
			if links++; links > maxLinks {
				return 0, syscall.ELOOP
			}
			target, err := readLinkAt(directory, name)
			if err != nil {
				return 0, err
			}
			rest = append(stepsOf(target), rest...)
			if next = "."; filepath.IsAbs(target) {
				next = "/"
			}
		}
		opened, err := openDirectory(directory, next)
		if err != nil {
			return 0, err
		}
		syscall.Close(directory)
		directory = opened
	}
	return 0, syscall.ENOENT
}

// checkLink checks that only trusted users control a symbolic link. The owner of
// its directory could replace the link after this check.
func checkLink(directory int, name string, owner uint32, isTrusted func(uint32) bool) error {
	parent, _, err := statusAt(directory, ".")
	if err != nil {
		return err
	}
	for _, user := range []uint32{owner, parent} {
		if !isTrusted(user) {
			return fmt.Errorf("%w: %q in the path is a symbolic link that the user %d controls",
				os.ErrPermission, name, user)
		}
	}
	return nil
}

// stepsOf returns the names in a path.
func stepsOf(path string) []string {
	var steps []string
	for step := range strings.SplitSeq(path, "/") {
		if step != "" && step != "." {
			steps = append(steps, step)
		}
	}
	return steps
}
