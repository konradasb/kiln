package kiln

import (
	"encoding/binary"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"strings"
	"unicode"
)

// maxContentSize is the maximum size of the content of a message.
const maxContentSize = 64 << 10

// messageHeaderSize is the size of the header, which consists of the kind and
// the content size.
const messageHeaderSize = 5

// messageKind is the kind of a message in the agent protocol, which
// docs/guest-agent.md in the repository of Kiln describes.
type messageKind byte

// The kinds of messages.
const (
	messageRequest messageKind = iota + 1
	messageControl
	messageEntry
	messageInput
	messageOutput
	messageErrorOutput
	messageEnded
	messageRefused
	messageConnected
)

// The JSON documents in messages.
type (
	agentRequest struct {
		Run        *runCommand    `json:"run,omitempty"`
		WriteFiles *writeFiles    `json:"write_files,omitempty"`
		ReadFiles  *readFiles     `json:"read_files,omitempty"`
		Connect    *connectToPort `json:"connect,omitempty"`
	}
	runCommand struct {
		Program     string            `json:"program"`
		Arguments   []string          `json:"arguments,omitempty"`
		Environment map[string]string `json:"environment,omitempty"`
		Directory   string            `json:"directory,omitempty"`
		User        string            `json:"user,omitempty"`
		Terminal    *TerminalSize     `json:"terminal,omitempty"`
	}
	writeFiles struct {
		Path string `json:"path"`
		Name string `json:"name"`
	}
	readFiles struct {
		Path string `json:"path"`
	}
	connectToPort struct {
		Port uint16 `json:"port"`
	}
	commandControl struct {
		Signal int           `json:"signal,omitempty"`
		Resize *TerminalSize `json:"resize,omitempty"`
	}
	copiedEntry struct {
		Path   []string  `json:"path"`
		Kind   entryKind `json:"kind"`
		Target string    `json:"target,omitempty"`
		Mode   uint32    `json:"mode"`
	}
	ending struct {
		Exited    *int `json:"exited"`
		Signalled *int `json:"signalled"`
	}
)

// entryKind is the type of a copied file.
type entryKind string

// The types of copied files.
const (
	entryFile      entryKind = "file"
	entryDirectory entryKind = "directory"
	entryLink      entryKind = "link"
)

// writeMessage sends a message with binary content.
func writeMessage(sink io.Writer, kind messageKind, content []byte) error {
	if len(content) > maxContentSize {
		return fmt.Errorf("kiln: a message with %d bytes is too large", len(content))
	}
	_, err := sink.Write(messageOf(kind, content))
	return err
}

// messageOf returns a message with content of at most maxContentSize bytes.
func messageOf(kind messageKind, content []byte) []byte {
	message := make([]byte, 0, messageHeaderSize+len(content))
	message = append(message, byte(kind))
	message = binary.LittleEndian.AppendUint32(message, uint32(len(content)))
	return append(message, content...)
}

// contentSize returns the size of the content of a message with this header.
func contentSize(header []byte) (int, error) {
	size := binary.LittleEndian.Uint32(header[1:messageHeaderSize])
	if size > maxContentSize {
		return 0, fmt.Errorf("%w: the message size of %d bytes exceeds the limit", ErrAgentProtocol, size)
	}
	return int(size), nil
}

// writeDocument sends a message with JSON content.
func writeDocument(sink io.Writer, kind messageKind, document any) error {
	content, err := json.Marshal(document)
	if err != nil {
		return err
	}
	return writeMessage(sink, kind, content)
}

// readMessage reads the next message of the guest.
func readMessage(source io.Reader) (messageKind, []byte, error) {
	var header [messageHeaderSize]byte
	if _, err := io.ReadFull(source, header[:]); err != nil {
		return 0, nil, fmt.Errorf("%w: %w", ErrAgentProtocol, err)
	}
	size, err := contentSize(header[:])
	if err != nil {
		return 0, nil, err
	}
	content := make([]byte, size)
	if _, err := io.ReadFull(source, content); err != nil {
		return 0, nil, fmt.Errorf("%w: %w", ErrAgentProtocol, err)
	}
	return messageKind(header[0]), content, nil
}

// readDocument parses the JSON content of a message of the guest.
func readDocument(content []byte, document any) error {
	if err := json.Unmarshal(content, document); err != nil {
		return fmt.Errorf("%w: %w", ErrAgentProtocol, err)
	}
	return nil
}

// refusalOf returns the error in a refusal. The guest must not control the
// terminal in which a program prints the error.
func refusalOf(content []byte) error {
	refusal := new(AgentError)
	if err := readDocument(content, refusal); err != nil {
		return err
	}
	refusal.Message = withoutControlCharacters(refusal.Message)
	return refusal
}

// withoutControlCharacters replaces each control character of a text.
func withoutControlCharacters(text string) string {
	return strings.Map(func(character rune) rune {
		if unicode.IsControl(character) {
			return unicode.ReplacementChar
		}
		return character
	}, text)
}

// strayMessage returns the error for a message that is not valid at this point.
func strayMessage(kind messageKind) error {
	return fmt.Errorf("%w: unexpected message of kind %d", ErrAgentProtocol, kind)
}

// result returns the result of a command, as [Cmd.Wait] does.
func (e ending) result() error {
	switch {
	case e.Exited != nil && *e.Exited == 0:
		return nil
	case e.Exited != nil:
		return &ExitError{Code: *e.Exited}
	case e.Signalled != nil:
		return &ExitError{Signal: *e.Signalled}
	default:
		return errors.Join(ErrAgentProtocol, errors.New("the exit status is missing"))
	}
}
