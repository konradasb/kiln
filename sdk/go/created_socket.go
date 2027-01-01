package kiln

import "os"

// createdSocket is a socket that this program has created for another process.
//
// Once no process listens on the socket, another program can replace it at the
// same path, for example to start a VM there. A cleanup must neither remove the
// new socket nor send it requests.
type createdSocket struct {
	path string
	file os.FileInfo
}

// newCreatedSocket remembers the socket at a path. This program must still listen
// on it, so that no other program can have replaced it.
func newCreatedSocket(path string) (*createdSocket, error) {
	file, err := os.Lstat(path)
	if err != nil {
		return nil, err
	}
	return &createdSocket{path: path, file: file}, nil
}

// isPresent returns whether the socket is still at its path.
func (s *createdSocket) isPresent() bool {
	file, err := os.Lstat(s.path)
	// Some file systems give the number of a removed file to the next one. The last
	// modification of a socket is its creation.
	return err == nil && os.SameFile(file, s.file) && file.ModTime().Equal(s.file.ModTime())
}
