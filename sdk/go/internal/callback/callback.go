// Package callback calls functions of the user of a server library. A panic in
// such a function must not end the server, which other VMs use.
package callback

import (
	"errors"
	"log/slog"
	"runtime"
	"runtime/debug"
	"strings"
	"sync"

	"github.com/konradasb/kiln/sdk/go/internal/limitedlog"
)

// ErrPanic is the result of a function that has panicked. It contains no
// details, because the VM receives it.
var ErrPanic = errors.New("a function of the server panicked")

// Call calls a function. If it panics, Call logs the panic and returns ErrPanic.
// A nil log means [slog.Default].
//
// A VM can repeat the request that causes a panic. The rate of the messages is
// therefore limited for each log and line of code that panics.
func Call[Result any](log *slog.Logger, function func() (Result, error)) (result Result, err error) {
	defer func() {
		value := recover()
		if value == nil {
			return
		}
		if log == nil {
			log = slog.Default()
		}
		limitedLog(source{log: log, line: panickingLine()}).
			Add(failure{log: log, value: value, stack: string(debug.Stack())})
		err = ErrPanic
	}()
	return function()
}

// failure is a panic.
type failure struct {
	log   *slog.Logger
	value any
	stack string
}

// write logs a panic.
func (f failure) write(omitted int) {
	details := []any{"panic", f.value, "stack", f.stack}
	if omitted > 0 {
		details = append(details, "omitted", omitted)
	}
	f.log.Error(ErrPanic.Error(), details...)
}

// line is a line of source code.
type line struct {
	file   string
	number int
}

// source identifies the panics whose messages have a common limit. A process can
// have several servers, each with its own log.
type source struct {
	log  *slog.Logger
	line line
}

// logs contains a [*limitedlog.Log] for each [source] that has recently panicked.
var logs sync.Map

// limitedLog returns the log for the panics of a source.
func limitedLog(from source) *limitedlog.Log[failure] {
	limited, isKnown := logs.Load(from)
	if !isKnown {
		created := &limitedlog.Log[failure]{Write: failure.write}
		created.Idle = func() { logs.CompareAndDelete(from, created) }
		limited, _ = logs.LoadOrStore(from, created)
	}
	return limited.(*limitedlog.Log[failure])
}

// panickingLine returns the line that caused the current panic. A deferred
// function must call it.
func panickingLine() line {
	const maxDepth = 32
	callers := make([]uintptr, maxDepth)
	frames := runtime.CallersFrames(callers[:runtime.Callers(1, callers)])
	isPanic := false
	for {
		frame, hasMore := frames.Next()
		isRuntime := strings.HasPrefix(frame.Function, "runtime.")
		if isPanic && !isRuntime {
			return line{file: frame.File, number: frame.Line}
		}
		// The functions of the runtime follow the deferred functions.
		isPanic = isPanic || isRuntime
		if !hasMore {
			return line{}
		}
	}
}
