package kiln

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"os"
	"os/exec"
	"slices"
	"strconv"
	"strings"
	"syscall"
	"time"
)

const (
	// maxPiece is the size of a single read from the program that creates networks.
	maxPiece = 16 << 10

	// lastMessagesDelay is the time for the last messages of the program after it has
	// ended.
	lastMessagesDelay = time.Second
)

// CreateNetworks creates networks for a network card with the backend
// [NetworkAutomatic] or [NetworkUser], for example one for each child of a
// fork:
//
//	card := vm.Spec.Networks[0]
//	networks, err := kiln.CreateNetworks(ctx, exec.Command("kiln"), card, 2)
//	if err != nil {
//		return err
//	}
//	for index, network := range networks {
//		defer network.Close()
//		children[index].Networks = map[string]kiln.ChildNetwork{card.ID: network}
//	}
//
// The command contains the program, and CreateNetworks adds the arguments. The
// program needs the same privileges as for a VM with this network. A network
// exists until all of its files are closed. A VM has its own copies of them, so
// close the networks after the fork.
//
// A [NetworkUser] network publishes the [Network.Ports] of the card. The parent
// of a fork still uses its ports, so remove or change them for a child, and
// create one network at a time.
func CreateNetworks(
	ctx context.Context, command *exec.Cmd, card Network, count int,
) ([]ChildNetwork, error) {
	if ctx.Err() != nil {
		return nil, fmt.Errorf("kiln: cannot create networks: %w", context.Cause(ctx))
	}
	document, err := json.Marshal(card)
	if err != nil {
		return nil, fmt.Errorf("kiln: cannot create networks: %w", err)
	}
	near, far, err := socketPair()
	if err != nil {
		return nil, fmt.Errorf("kiln: cannot create networks: %w", err)
	}
	defer near.Close()
	defer far.Close()
	var messages bytes.Buffer
	command.Stdout = far
	if command.Stderr == nil {
		command.Stderr = &messages
	}
	if command.WaitDelay == 0 {
		command.WaitDelay = lastMessagesDelay
	}
	command.Args = append(command.Args,
		"network", "create", "--count", strconv.Itoa(count), string(document))
	if err := command.Start(); err != nil {
		return nil, fmt.Errorf("kiln: cannot create networks: %w", err)
	}
	// The program has a copy. Without this, the read would not end.
	far.Close()
	stop := context.AfterFunc(ctx, func() {
		_ = command.Process.Kill()
		// A process that the program has started can have copies of its files.
		_ = near.SetReadDeadline(time.Unix(1, 0))
	})
	defer stop()
	line, files, received := receiveFiles(near)
	networks, err := newNetworks(line, files)
	switch ended := command.Wait(); {
	case ctx.Err() != nil:
		err = fmt.Errorf("kiln: cannot create networks: %w", context.Cause(ctx))
	case ended != nil && !errors.Is(ended, exec.ErrWaitDelay):
		err = fmt.Errorf("kiln: cannot create networks: %w: %s",
			ended, strings.TrimSpace(messages.String()))
	case received != nil:
		err = fmt.Errorf("kiln: cannot create networks: %w", received)
	}
	if err != nil {
		for _, file := range files {
			file.Close()
		}
		return nil, err
	}
	return networks, nil
}

// Close closes all files of the network. VMs that use the network keep it.
func (n ChildNetwork) Close() error {
	var err error
	for _, file := range slices.Concat([]*os.File{n.Device, n.Rules}, n.OtherQueues, n.Vhost) {
		if file != nil {
			err = errors.Join(err, file.Close())
		}
	}
	return err
}

// newNetworks returns the networks in a document that refers to files by index.
func newNetworks(document []byte, files []*os.File) ([]ChildNetwork, error) {
	var sent []newNetwork
	if err := json.Unmarshal(document, &sent); err != nil {
		return nil, fmt.Errorf("%w: %w", ErrInvalidResponse, err)
	}
	var missing error
	file := func(passed passedFile) *os.File {
		if passed.Position < 0 || passed.Position >= len(files) {
			missing = fmt.Errorf("%w: file %d is missing", ErrInvalidResponse, passed.Position)
			return nil
		}
		return files[passed.Position]
	}
	networks := make([]ChildNetwork, 0, len(sent))
	for _, network := range sent {
		created := ChildNetwork{
			Device: file(network.Device), MTU: network.MTU,
			Address: network.Address, Ports: network.Ports,
		}
		for _, queue := range network.OtherQueues {
			created.OtherQueues = append(created.OtherQueues, file(queue))
		}
		if network.Rules != nil {
			created.Rules = file(*network.Rules)
		}
		networks = append(networks, created)
	}
	return networks, missing
}

// socketPair returns two connected Unix sockets.
func socketPair() (*net.UnixConn, *os.File, error) {
	// No other process that starts at the same time may inherit the sockets.
	syscall.ForkLock.RLock()
	pair, err := syscall.Socketpair(syscall.AF_UNIX, syscall.SOCK_STREAM, 0)
	if err == nil {
		syscall.CloseOnExec(pair[0])
		syscall.CloseOnExec(pair[1])
	}
	syscall.ForkLock.RUnlock()
	if err != nil {
		return nil, nil, os.NewSyscallError("socketpair", err)
	}
	near, far := os.NewFile(uintptr(pair[0]), "socket"), os.NewFile(uintptr(pair[1]), "socket")
	defer near.Close()
	conn, err := net.FileConn(near)
	if err != nil {
		far.Close()
		return nil, nil, err
	}
	return conn.(*net.UnixConn), far, nil
}

// receiveFiles reads until the end of the connection. It returns the data and
// the attached files, also after an error.
func receiveFiles(conn *net.UnixConn) ([]byte, []*os.File, error) {
	var data []byte
	var files []*os.File
	piece := make([]byte, maxPiece)
	control := make([]byte, syscall.CmsgSpace(4*maxPassedFiles))
	for {
		size, controlSize, _, _, err := conn.ReadMsgUnix(piece, control)
		if errors.Is(err, io.EOF) {
			return data, files, nil
		}
		if err != nil {
			return data, files, err
		}
		messages, err := syscall.ParseSocketControlMessage(control[:controlSize])
		if err != nil {
			return data, files, err
		}
		for _, message := range messages {
			descriptors, err := syscall.ParseUnixRights(&message)
			if err != nil {
				return data, files, err
			}
			for _, descriptor := range descriptors {
				syscall.CloseOnExec(descriptor)
				files = append(files, os.NewFile(uintptr(descriptor), "network"))
			}
		}
		data = append(data, piece[:size]...)
	}
}
