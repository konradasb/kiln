package kiln

import (
	"errors"
	"net"
	"os"
	"path/filepath"
	"syscall"
	"testing"
)

// nobody trusts no user, so that the files of a test belong to another one.
func nobody(uint32) bool { return false }

func TestLinksOfOtherUsersAreNotFollowed(t *testing.T) {
	// The path of the directory can contain links of root.
	files, err := filepath.EvalSymlinks(scratch(t))
	if err != nil {
		t.Fatal(err)
	}
	inner := filepath.Join(files, "inner")
	if err := os.Mkdir(inner, 0o700); err != nil {
		t.Fatal(err)
	}
	socket := filepath.Join(inner, "socket")
	listener, err := net.Listen("unix", socket)
	if err != nil {
		t.Fatal(err)
	}
	defer listener.Close()
	for link, target := range map[string]string{
		"to-socket": "inner/socket", "to-directory": inner, "endless": "endless",
	} {
		if err := os.Symlink(target, filepath.Join(files, link)); err != nil {
			t.Fatal(err)
		}
	}

	for _, path := range []string{socket, inner + "/../inner/./socket"} {
		owner, err := ownerWithTrusted(path, nobody)
		if want := (socketOwner{isChecked: true, user: uint32(os.Geteuid())}); err != nil || owner != want {
			t.Errorf("%s: got %v, %v", path, owner, err)
		}
	}
	for _, path := range []string{"to-socket", "to-directory/socket"} {
		path = filepath.Join(files, path)
		if _, err := ownerWithTrusted(path, nobody); !errors.Is(err, os.ErrPermission) {
			t.Errorf("%s: got %v", path, err)
		}
		if owner, err := ownerOfSocket(path); err != nil || owner.isChecked {
			t.Errorf("%s: got %v, %v", path, owner, err)
		}
	}
	for path, want := range map[string]error{"endless": syscall.ELOOP, "missing": os.ErrNotExist} {
		if _, err := ownerOfSocket(filepath.Join(files, path)); !errors.Is(err, want) {
			t.Errorf("%s: got %v", path, err)
		}
	}
	t.Chdir(inner)
	if _, err := ownerOfSocket("socket"); err != nil {
		t.Error(err)
	}
}

func TestTheProcessHasTheUserOfTheSocket(t *testing.T) {
	socket := serveConnections(t, func(*net.UnixConn) {})
	conn, err := net.DialUnix("unix", nil, &net.UnixAddr{Name: socket, Net: "unix"})
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close()
	own := uint32(os.Geteuid())
	for _, owner := range []socketOwner{{}, {isChecked: true, user: own}} {
		if err := owner.check(conn); err != nil {
			t.Error(err)
		}
	}
	other := socketOwner{isChecked: true, user: own + 1}
	if err := other.check(conn); !errors.Is(err, os.ErrPermission) {
		t.Errorf("got %v", err)
	}
}

func TestAClientChecksThePathOfItsSocket(t *testing.T) {
	socket := serveConnections(t, func(conn *net.UnixConn) {
		if _, ok := readFakeRequest(t, conn); ok {
			writeAnswer(conn, 200, `{"vms":[]}`)
		}
	})
	socket, err := filepath.EvalSymlinks(socket)
	if err != nil {
		t.Fatal(err)
	}
	link := filepath.Join(filepath.Dir(socket), "link")
	if err := os.Symlink(socket, link); err != nil {
		t.Fatal(err)
	}
	for _, path := range []string{socket, link} {
		if _, err := NewClient(path).VMs(t.Context()); err != nil {
			t.Error(err)
		}
	}
	// The files belong to another user than the client.
	currentUser = func() int { return os.Geteuid() + 1 }
	defer func() { currentUser = os.Geteuid }()
	if _, err := NewClient(socket).VMs(t.Context()); err != nil {
		t.Error(err)
	}
	_, err = NewClient(link).VMs(t.Context())
	if !errors.Is(err, ErrNotConnected) || !errors.Is(err, os.ErrPermission) {
		t.Errorf("got %v", err)
	}
}

func BenchmarkOwnerOfSocket(b *testing.B) {
	path := b.TempDir()
	for b.Loop() {
		if _, err := ownerOfSocket(path); err != nil {
			b.Fatal(err)
		}
	}
}
