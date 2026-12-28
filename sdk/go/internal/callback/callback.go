// Package callback calls functions of the user of a server library. A panic in
// such a function must not end the server, which other VMs use.
package callback

import (
	"errors"
	"log/slog"
	"runtime/debug"
)

// ErrPanic is the result of a function that has panicked. It contains no
// details, because the VM receives it.
var ErrPanic = errors.New("a function of the server panicked")

// Call calls a function. If it panics, Call logs the panic and returns ErrPanic.
// A nil log means [slog.Default].
func Call[Result any](log *slog.Logger, function func() (Result, error)) (result Result, err error) {
	defer func() {
		value := recover()
		if value == nil {
			return
		}
		if log == nil {
			log = slog.Default()
		}
		log.Error(ErrPanic.Error(), "panic", value, "stack", string(debug.Stack()))
		err = ErrPanic
	}()
	return function()
}
