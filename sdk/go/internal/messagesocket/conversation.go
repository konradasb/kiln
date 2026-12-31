package messagesocket

import (
	"context"
	"errors"
	"log/slog"
	"sync"

	"github.com/konradasb/kiln/sdk/go/internal/callback"
)

// Hold calls converse with the packets of a VM, and then closes the connection.
// The next packet is received when converse has taken the previous one. A VM that
// does not read the messages of the server blocks converse, so it cannot make
// further requests.
//
// The context of converse ends with the connection. Its cause is then the result
// of the conversation, except that Hold returns nil if the VM has closed the
// connection. An error of [InPacket] remains the result, because a VM that has
// failed closes the connection at once. A panic of converse is an error, which
// is logged.
//
// If the conversation fails, failed returns the last message for the VM. It
// returns nil if the error is not a failure, and Hold then returns nil too.
func Hold(
	ctx context.Context, connection Connection, log *slog.Logger,
	converse func(ctx context.Context, received <-chan []byte) error, failed func(error) any,
) error {
	ctx, cancel := context.WithCancelCause(ctx)
	received := make(chan []byte)
	var receiver sync.WaitGroup
	receiver.Go(func() {
		for {
			packet, err := connection.Receive()
			if err != nil {
				cancel(err)
				return
			}
			select {
			case received <- packet:
			case <-ctx.Done():
				return
			}
		}
	})
	_, err := callback.Call(log, func() (struct{}, error) { return struct{}{}, converse(ctx, received) })
	// Errors that result from the end of the connection, such as a cancelled
	// fetch, are not reported.
	var ofPacket packetError
	if cause := context.Cause(ctx); cause != nil && !errors.As(err, &ofPacket) {
		err = cause
	}
	if errors.Is(err, ErrClosed) {
		err = nil
	}
	if err != nil {
		if message := failed(err); message == nil {
			err = nil
		} else {
			// If this fails, the end of the connection indicates the failure.
			_ = connection.SendLast(message)
		}
	}
	cancel(err)
	err = errors.Join(err, connection.Close())
	receiver.Wait()
	return err
}

// packetError is an error that a packet of a VM contains or causes.
type packetError struct{ error }

func (e packetError) Unwrap() error { return e.error }

// InPacket marks the error that a packet of a VM contains or causes, so that
// [Hold] returns it even if the connection has ended. It returns nil for nil.
func InPacket(err error) error {
	if err == nil {
		return nil
	}
	return packetError{err}
}

// Next waits for a message of a VM.
func Next[Message comparable](ctx context.Context, received <-chan []byte) (Message, error) {
	select {
	case packet := <-received:
		message, err := Parse[Message](packet)
		return message, InPacket(err)
	case <-ctx.Done():
		var none Message
		return none, context.Cause(ctx)
	}
}
