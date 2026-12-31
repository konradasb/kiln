package kiln

import (
	"syscall"
	"testing"
)

func TestSignalsHaveTheirNumbersInLinux(t *testing.T) {
	for signal, expected := range map[syscall.Signal]int{
		syscall.SIGHUP: 1, syscall.SIGBUS: 7, syscall.SIGUSR1: 10, syscall.SIGUSR2: 12,
		syscall.SIGTERM: 15, syscall.SIGCHLD: 17, syscall.SIGCONT: 18, syscall.SIGSTOP: 19,
		syscall.SIGTSTP: 20, syscall.SIGURG: 23, syscall.SIGWINCH: 28, syscall.SIGIO: 29,
		syscall.SIGSYS: 31,
	} {
		if number, err := linuxSignal(signal); number != expected || err != nil {
			t.Errorf("%v: %d, %v instead of %d", signal, number, err, expected)
		}
	}
	// The agent would end the command after an invalid number.
	for _, signal := range []syscall.Signal{-1, 0, 32, 64} {
		if number, err := linuxSignal(signal); err == nil {
			t.Errorf("signal %d has the number %d", int(signal), number)
		}
	}
}
