package kiln

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"net"
	"os"
	"path/filepath"
	"strings"
	"unicode/utf8"
)

// CopyIn copies a file or a directory tree into the guest. If to is an existing
// directory, the copy is created in it, as with cp. Links in a directory are
// copied as links. After an error, a part of the copy may exist.
func (a *Agent) CopyIn(ctx context.Context, from, to string) error {
	name, err := copyName(from)
	if err != nil {
		return err
	}
	return a.sendFiles(ctx, to, name, func(conn net.Conn) error { return sendTree(conn, from) })
}

// WriteFile writes a file in the guest with this content and these permissions,
// like [os.WriteFile]. The umask of the guest agent, usually 0o022, removes some
// of the permissions. The call replaces an existing file. The directory must
// exist. After an error, a part of the file may exist. To read a file, run cat.
func (a *Agent) WriteFile(
	ctx context.Context, path string, content []byte, mode fs.FileMode,
) error {
	// Without a name, the agent refuses a path that is a directory.
	return a.sendFiles(ctx, path, "", func(conn net.Conn) error {
		entry := copiedEntry{Path: []string{}, Kind: entryFile, Mode: uint32(mode.Perm())}
		if err := writeDocument(conn, messageEntry, entry); err != nil {
			return err
		}
		return sendContent(conn, bytes.NewReader(content))
	})
}

// sendFiles sends files to a path in the guest. The name is that of the copy in
// an existing directory.
func (a *Agent) sendFiles(
	ctx context.Context, to, name string, send func(net.Conn) error,
) error {
	return a.converse(ctx, func(conn net.Conn) error {
		request := agentRequest{WriteFiles: &writeFiles{Path: to, Name: name}}
		err := writeDocument(conn, messageRequest, request)
		if err == nil {
			err = send(conn)
		}
		if err == nil {
			err = writeMessage(conn, messageInput, nil)
		}
		if err != nil && !isGone(err) {
			return err
		}
		// If the agent has closed the connection, it has probably sent the reason.
		kind, content, readErr := readMessage(conn)
		switch {
		case readErr != nil:
			return errors.Join(readErr, err)
		case kind == messageRefused:
			return refusalOf(content)
		case kind != messageEnded:
			return strayMessage(kind)
		}
		return err
	})
}

// CopyOut copies a file or a directory tree from the guest. If to is an
// existing directory, the copy is created in it, as with cp. After an error, a
// part of the copy may exist.
//
// The guest determines the amount of data, which is unlimited by default. If it
// exceeds [WithMaxCopySize], the error matches [ErrGuestDataTooLarge]. Links in a
// directory are copied as links, whose targets can be any path. CopyOut itself
// does not follow links out of the copied directory.
func (a *Agent) CopyOut(ctx context.Context, from, to string) error {
	name, err := copyName(from)
	if err != nil {
		return err
	}
	destination, err := newCopyDestination(to, name, a.maxCopySize)
	if err != nil {
		return err
	}
	err = a.converse(ctx, func(conn net.Conn) error {
		request := agentRequest{ReadFiles: &readFiles{Path: from}}
		if err := writeDocument(conn, messageRequest, request); err != nil {
			return err
		}
		return receiveTree(conn, destination)
	})
	if closed := destination.close(); err == nil && closed != nil {
		err = &copyError{closed}
	}
	return err
}

// converse connects to the agent, and closes the connection when the context
// ends.
func (a *Agent) converse(ctx context.Context, speak func(net.Conn) error) error {
	conn, err := a.connect(ctx)
	if err != nil {
		return err
	}
	defer conn.Close()
	stop := context.AfterFunc(ctx, func() { conn.Close() })
	defer stop()
	err = speak(conn)
	if err != nil && ctx.Err() != nil {
		return context.Cause(ctx)
	}
	return err
}

// copyName returns the last name of a path, which must be valid for a copy.
func copyName(path string) (string, error) {
	name := filepath.Base(withoutEnding(path))
	if !isEntryName(name) {
		return "", fmt.Errorf("kiln: %q does not end with a valid name for a copy", path)
	}
	return name, nil
}

// withoutEnding removes a final "/" or "/." from a path.
func withoutEnding(path string) string {
	for {
		shorter := strings.TrimSuffix(strings.TrimRight(path, "/"), "/.")
		if shorter == path || shorter == "" {
			return path
		}
		path = shorter
	}
}

// isEntryName returns whether a name is valid for an entry in a directory. Such
// names come from the guest, and must not refer to other locations.
func isEntryName(name string) bool {
	return name != "" && name != "." && name != ".." &&
		!strings.ContainsAny(name, "/\x00") && utf8.ValidString(name)
}

// sendTree sends a file or a directory tree. If path is a link, its target is
// sent.
func sendTree(conn net.Conn, from string) error {
	resolved, err := filepath.EvalSymlinks(from)
	if err != nil {
		return fmt.Errorf("kiln: %w", err)
	}
	return filepath.WalkDir(resolved, func(path string, entry fs.DirEntry, err error) error {
		if err != nil {
			return fmt.Errorf("kiln: %w", err)
		}
		relative, err := filepath.Rel(resolved, path)
		if err != nil {
			return err
		}
		names := []string{}
		if relative != "." {
			names = strings.Split(relative, string(filepath.Separator))
		}
		return sendEntry(conn, path, names, entry)
	})
}

// sendEntry sends a file, a directory or a link.
func sendEntry(conn net.Conn, path string, names []string, entry fs.DirEntry) error {
	info, err := entry.Info()
	if err != nil {
		return fmt.Errorf("kiln: %w", err)
	}
	// The names above the copy are irrelevant.
	if !utf8.ValidString(strings.Join(names, "")) {
		return fmt.Errorf("kiln: the name of %q is not valid UTF-8", path)
	}
	sent := copiedEntry{Path: names, Mode: uint32(info.Mode().Perm())}
	switch info.Mode().Type() {
	case fs.ModeDir:
		sent.Kind = entryDirectory
	case fs.ModeSymlink:
		sent.Kind = entryLink
		if sent.Target, err = os.Readlink(path); err != nil {
			return fmt.Errorf("kiln: %w", err)
		}
		if !utf8.ValidString(sent.Target) {
			return fmt.Errorf("kiln: the target of the link %q is not valid UTF-8", path)
		}
	case 0:
		sent.Kind = entryFile
		// The file is opened first, so that the guest does not create a file without
		// content after an error.
		file, err := os.Open(path)
		if err != nil {
			return fmt.Errorf("kiln: %w", err)
		}
		defer file.Close()
		if err := writeDocument(conn, messageEntry, sent); err != nil {
			return err
		}
		return sendContent(conn, file)
	default:
		return fmt.Errorf("kiln: %s is neither a file, a directory nor a link", path)
	}
	return writeDocument(conn, messageEntry, sent)
}

// sendContent sends the content of a file.
func sendContent(conn net.Conn, file io.Reader) error {
	content := make([]byte, maxContentSize)
	for {
		count, err := file.Read(content)
		if count > 0 {
			if err := writeMessage(conn, messageInput, content[:count]); err != nil {
				return err
			}
		}
		if errors.Is(err, io.EOF) {
			return nil
		}
		if err != nil {
			return fmt.Errorf("kiln: %w", err)
		}
	}
}

// receiveTree creates the files that the guest sends.
func receiveTree(conn net.Conn, destination *copyDestination) error {
	for {
		kind, content, err := readMessage(conn)
		if err != nil {
			return err
		}
		switch kind {
		case messageEntry:
			var entry copiedEntry
			if err = readDocument(content, &entry); err == nil {
				err = destination.add(entry)
			}
		case messageOutput:
			err = destination.write(content)
		case messageEnded:
			if !destination.hasStarted {
				return fmt.Errorf("%w: copy without a file", ErrAgentProtocol)
			}
			return nil
		case messageRefused:
			return refusalOf(content)
		default:
			return strayMessage(kind)
		}
		if err != nil {
			return &copyError{err}
		}
	}
}

// copyError is an error that may contain file names from the guest. Its message
// has no control characters, as that of a refusal.
type copyError struct {
	err error
}

func (e *copyError) Error() string {
	return withoutControlCharacters(e.err.Error())
}

func (e *copyError) Unwrap() error {
	return e.err
}
