package kiln

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"iter"
	"net/http"
	"strconv"
	"syscall"
	"time"
)

const (
	// maxEventSize is the maximum length of a line in the event stream.
	maxEventSize = 1 << 20

	// maxEventAttempts is the number of consecutive attempts to open the event
	// stream before its error is final.
	maxEventAttempts = 5

	// firstEventPause is the pause before the first attempt to open the stream
	// again. Each further pause is twice as long.
	firstEventPause = 100 * time.Millisecond

	// maxEventPause is the maximum pause between two attempts. After a stream that
	// has lasted for this time, the next pause is the first one again.
	maxEventPause = 5 * time.Second
)

// Events returns the past events of a VM, followed by new ones as they occur.
// It skips all events up to the number after.
//
//	for event, err := range client.Events(ctx, "web", 0) {
//		if err != nil {
//			return err
//		}
//		fmt.Println(event.Time, event.Type)
//	}
//
// If the server or a gateway closes the connection, the sequence connects again,
// and continues after the last event. It ends when the VM is deleted or its
// process has ended. An error is the last item. It follows five failed attempts
// to connect within a few seconds, or an error that another attempt cannot fix.
//
// A gateway on another host may close each connection, or refuse it, once the VM
// has no process. If all five attempts fail and the last one fails in this way,
// the sequence ends without an error.
//
// A server with too many event streams refuses another one with
// [ErrHostExhausted]. The first request is then repeated up to four times within
// two seconds. All its other errors are returned at once.
func (c *Client) Events(ctx context.Context, name string, after uint64) iter.Seq2[Event, error] {
	return func(yield func(Event, error) bool) {
		stream := eventStream{client: c, name: name, last: after, pause: firstEventPause}
		body, err := stream.open(ctx)
		for body != nil {
			opened := time.Now()
			var isOver bool
			isOver, err = stream.pass(ctx, body, yield)
			body.Close()
			if isOver {
				return
			}
			if err != nil {
				break
			}
			if time.Since(opened) >= maxEventPause {
				stream.pause = firstEventPause
			}
			body, err = stream.reopen(ctx)
		}
		if err != nil {
			yield(Event{}, err)
		}
	}
}

// eventStream is the state of a sequence of events over several connections.
type eventStream struct {
	client *Client
	name   string

	// last is the number of the last event, or of the one before the first.
	last uint64

	// pause is the next pause between two attempts to connect.
	pause time.Duration
}

// request requests the events after the last one.
func (s *eventStream) request(ctx context.Context) (io.ReadCloser, error) {
	header := http.Header{}
	if s.last > 0 {
		header.Set("Last-Event-ID", strconv.FormatUint(s.last, 10))
	}
	path := vmPath(s.name, "events")
	response, err := s.client.send(ctx, request{method: http.MethodGet, path: path, header: header})
	if err != nil {
		return nil, err
	}
	return response.Body, nil
}

// open opens the stream for the first time. The process of the VM refuses it
// while it has too many streams, which can change soon.
func (s *eventStream) open(ctx context.Context) (io.ReadCloser, error) {
	for attempt := 1; ; attempt++ {
		body, err := s.request(ctx)
		if !errors.Is(err, ErrHostExhausted) || attempt == maxEventAttempts {
			return body, err
		}
		if err := s.wait(ctx); err != nil {
			return nil, err
		}
	}
}

// reopen opens the stream again after the last event. It returns neither a
// stream nor an error if the VM no longer exists.
func (s *eventStream) reopen(ctx context.Context) (io.ReadCloser, error) {
	for attempt := 1; ; attempt++ {
		if err := s.wait(ctx); err != nil {
			return nil, err
		}
		body, err := s.request(ctx)
		switch {
		case err == nil:
			return body, nil
		case ctx.Err() != nil, errors.Is(err, ErrAccessDenied):
			return nil, err
		case s.isGone(err):
			return nil, nil
		case attempt < maxEventAttempts:
		case s.isUnreachable(err):
			return nil, nil
		default:
			return nil, err
		}
	}
}

// wait waits for the time between two attempts.
func (s *eventStream) wait(ctx context.Context) error {
	pause := s.pause
	s.pause = min(2*pause, maxEventPause)
	select {
	case <-ctx.Done():
		return context.Cause(ctx)
	case <-time.After(pause):
		return nil
	}
}

// isGone returns whether an error shows that the VM no longer exists, or has no
// process.
func (s *eventStream) isGone(err error) bool {
	if errors.Is(err, ErrVMNotFound) {
		return true
	}
	return s.client.remote == nil && errors.Is(err, ErrNotConnected) &&
		(errors.Is(err, syscall.ENOENT) || errors.Is(err, syscall.ECONNREFUSED) ||
			errors.Is(err, errSocketReplaced))
}

// isUnreachable returns whether an error shows that a gateway has no connection
// to the VM, which may be gone.
func (s *eventStream) isUnreachable(err error) bool {
	return s.client.remote != nil &&
		(errors.Is(err, ErrInterrupted) || errors.Is(err, syscall.ECONNREFUSED))
}

// pass passes the events of one connection on. It returns true if the caller
// needs no further events. The end of the connection is not an error.
func (s *eventStream) pass(
	ctx context.Context, body io.Reader, yield func(Event, error) bool,
) (bool, error) {
	lines := bufio.NewScanner(body)
	lines.Buffer(nil, maxEventSize)
	lines.Split(completeLines)
	for lines.Scan() {
		// The document also contains the number. All other lines are irrelevant.
		document, isData := bytes.CutPrefix(lines.Bytes(), []byte("data:"))
		if !isData {
			continue
		}
		var event Event
		if err := json.Unmarshal(document, &event); err != nil {
			return false, fmt.Errorf("%w: %w", ErrInvalidResponse, err)
		}
		s.last = event.ID
		if !yield(event, nil) {
			return true, nil
		}
	}
	switch err := lines.Err(); {
	case ctx.Err() != nil:
		return false, context.Cause(ctx)
	case errors.Is(err, bufio.ErrTooLong):
		return false, fmt.Errorf("%w: %w", ErrInvalidResponse, err)
	}
	return false, nil
}

// completeLines is like [bufio.ScanLines], but omits a line without an end. The
// connection has ended within this line.
func completeLines(data []byte, isEnd bool) (int, []byte, error) {
	if isEnd && !bytes.ContainsRune(data, '\n') {
		return len(data), nil, nil
	}
	return bufio.ScanLines(data, isEnd)
}
